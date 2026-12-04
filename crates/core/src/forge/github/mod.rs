//! GitHub, asked through the `gh` program.
//!
//! `gh` already knows how to sign in, so `why` never sees a token.

mod cache;
mod gh;
mod remote;

use std::collections::BTreeMap;
use std::thread;

use serde_json::{Value, json};

use self::cache::Cached;
use super::{Answer, Forge, Issue, Provenance, PullRequest, ReviewComment};
use crate::error::{Error, Result};
use crate::oid::Oid;
use crate::repo::Repo;

/// How much is asked for at once. GitHub turns down questions whose answer could be too long.
const BATCH: usize = 20;

/// How many requests run at the same time.
const AT_ONCE: usize = 5;

const FIELDS: &str = "number title body url merged mergeCommit { oid } \
    reviewThreads(first: 20) { nodes { isResolved path line \
        comments(first: 5) { nodes { author { login } body } } } } \
    closingIssuesReferences(first: 10) { nodes { number title body url } }";

/// The GitHub repository a clone belongs to, with answers kept for a while.
pub(crate) fn for_repo(repo: &Repo) -> Result<Box<dyn Forge>> {
    // In a fork, pull requests belong to the repository it was forked from.
    for name in ["upstream", "origin"] {
        if let Some(slug) = repo.remote_url(name)?.as_deref().and_then(remote::parse) {
            let github = GitHub { owner: slug.owner, name: slug.name, ask: gh::graphql };
            return Ok(Cached::wrap(github));
        }
    }
    Err(Error::Forge("no remote of this repository is on github.com".to_owned()))
}

/// A repository on GitHub.
struct GitHub {
    owner: String,
    name: String,
    /// Sends a GraphQL request and gives the response.
    ask: fn(&Value) -> Result<Value>,
}

impl GitHub {
    /// Asks for several things about the repository, and gives the answer to each.
    fn repository(&self, selection: &str) -> Result<Value> {
        let query = format!(
            "query($owner: String!, $name: String!) \
             {{ repository(owner: $owner, name: $name) {{ {selection} }} }}"
        );
        let request =
            json!({ "query": query, "variables": { "owner": self.owner, "name": self.name } });
        let mut response = (self.ask)(&request)?;

        // Asking for a pull request that does not exist is an error to GitHub, not to us.
        let serious = response["errors"].as_array().into_iter().flatten().find(|error| {
            error["type"] != "NOT_FOUND" || error["path"].as_array().is_none_or(|p| p.len() < 2)
        });
        if let Some(error) = serious {
            let message = error["message"].as_str().unwrap_or("unknown error");
            return Err(Error::Forge(format!("GitHub says: {message}")));
        }
        match response["data"]["repository"].take() {
            Value::Null => Err(Error::Forge(format!(
                "GitHub has no repository {}/{} that you can see",
                self.owner, self.name
            ))),
            repository => Ok(repository),
        }
    }

    /// Asks about many things, a few requests at a time.
    fn in_batches<K: Ord + Copy + Sync, V: Send>(
        &self,
        keys: &[K],
        question: impl Fn(&K) -> String + Sync,
        answer: impl Fn(&K, &Value) -> Option<V> + Sync,
    ) -> Answer<K, V> {
        let ask = |batch: &[K]| -> Result<Vec<Option<V>>> {
            let answers = self.repository(&batch.iter().map(&question).collect::<String>())?;
            Ok(batch.iter().map(|key| answer(key, &answers)).collect())
        };

        let (mut found, mut error) = (BTreeMap::new(), None);
        for round in keys.chunks(BATCH * AT_ONCE) {
            let batches: Vec<&[K]> = round.chunks(BATCH).collect();
            let answers: Vec<Result<Vec<Option<V>>>> = thread::scope(|scope| {
                let running: Vec<_> =
                    batches.iter().map(|batch| scope.spawn(|| ask(batch))).collect();
                let lost = || Err(Error::Forge("a request was lost".to_owned()));
                running.into_iter().map(|r| r.join().unwrap_or_else(|_| lost())).collect()
            });
            for (batch, answers) in batches.into_iter().zip(answers) {
                match answers {
                    Ok(answers) => {
                        let pairs = batch.iter().zip(answers);
                        found.extend(pairs.filter_map(|(key, value)| Some((*key, value?))));
                    }
                    Err(failure) => error = Some(failure),
                }
            }
            if error.is_some() {
                break; // Asking on would most likely just take longer to fail.
            }
        }
        Answer { found, error }
    }
}

impl Forge for GitHub {
    fn pull_requests(&self, numbers: &[u64]) -> Answer<u64, PullRequest> {
        self.in_batches(
            numbers,
            |n| format!("p{n}: pullRequest(number: {n}) {{ {FIELDS} }} "),
            |n, answers| pull_request(&answers[format!("p{n}")]),
        )
    }

    fn numbers_for_commits(&self, commits: &[Oid]) -> Answer<Oid, u64> {
        self.in_batches(
            commits,
            |oid| {
                format!(
                    "c{oid}: object(oid: \"{oid}\") {{ ... on Commit {{ \
                     associatedPullRequests(first: 10) {{ nodes {{ number merged \
                     mergeCommit {{ oid }} baseRepository {{ nameWithOwner }} }} }} }} }} "
                )
            },
            |oid, answers| {
                let answer = &answers[format!("c{oid}")]["associatedPullRequests"];
                // An open pull request did not bring in anything yet, and one of another
                // repository has a number that means something else here.
                let here = format!("{}/{}", self.owner, self.name);
                let merged = || {
                    nodes(answer).filter(|pr| {
                        let base = pr["baseRepository"]["nameWithOwner"].as_str();
                        pr["merged"] == true && base.is_some_and(|b| b.eq_ignore_ascii_case(&here))
                    })
                };
                let exact = merged().find(|pr| self::oid(&pr["mergeCommit"]["oid"]) == Some(*oid));
                // With several to choose from, choosing would be guessing.
                let only = || merged().next().filter(|_| merged().count() == 1);
                exact.or_else(only)?["number"].as_u64()
            },
        )
    }
}

fn pull_request(value: &Value) -> Option<PullRequest> {
    let mut pr = PullRequest::unresolved(value["number"].as_u64()?, Provenance::Api);
    pr.title = text(&value["title"]);
    pr.body = text(&value["body"]).filter(|body| !body.trim().is_empty());
    pr.url = text(&value["url"]);
    pr.merged = value["merged"].as_bool();
    pr.merge_commit = oid(&value["mergeCommit"]["oid"]);
    pr.review_comments = nodes(&value["reviewThreads"])
        .flat_map(|thread| {
            nodes(&thread["comments"]).filter_map(|comment| {
                Some(ReviewComment {
                    // Nobody is named once an account is gone; GitHub shows it like this too.
                    author: text(&comment["author"]["login"]).unwrap_or_else(|| "ghost".to_owned()),
                    body: text(&comment["body"])?,
                    path: text(&thread["path"]),
                    line: thread["line"].as_u64().and_then(|line| line.try_into().ok()),
                    resolved: thread["isResolved"].as_bool(),
                })
            })
        })
        .collect();
    pr.closes = nodes(&value["closingIssuesReferences"])
        .filter_map(|issue| {
            Some(Issue {
                number: issue["number"].as_u64()?,
                title: text(&issue["title"]),
                body: text(&issue["body"]),
                url: text(&issue["url"]),
            })
        })
        .collect();
    Some(pr)
}

fn nodes(value: &Value) -> impl Iterator<Item = &Value> {
    value["nodes"].as_array().into_iter().flatten()
}

fn oid(value: &Value) -> Option<Oid> {
    value.as_str()?.parse().ok()
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Forge, GitHub};
    use crate::error::{Error, Result};

    fn github(ask: fn(&Value) -> Result<Value>) -> GitHub {
        GitHub { owner: "ana".to_owned(), name: "app".to_owned(), ask }
    }

    #[test]
    fn a_pull_request_is_read_in_full() {
        let github = github(|request| {
            assert_eq!(request["variables"], json!({ "owner": "ana", "name": "app" }));
            Ok(json!({ "data": { "repository": { "p1": {
                "number": 1, "title": "Fix", "body": "Why", "url": "u", "merged": true,
                "reviewThreads": { "nodes": [{ "isResolved": true, "path": "f.rs", "line": 3,
                    "comments": { "nodes": [
                        { "author": { "login": "luis" }, "body": "Nice" },
                        { "author": null, "body": "Bye" }
                    ] } }] },
                "closingIssuesReferences": { "nodes": [{ "number": 9, "title": "Bug" }] }
            }, "p2": null } },
            "errors": [{ "type": "NOT_FOUND", "path": ["repository", "p2"], "message": "no" }] }))
        });
        let found = github.pull_requests(&[1, 2]).found;
        assert_eq!(found.len(), 1, "2 is not a pull request");
        let pr = &found[&1];
        assert_eq!((pr.title.as_deref(), pr.merged), (Some("Fix"), Some(true)));
        assert_eq!(pr.review_comments[0].line, Some(3));
        assert_eq!(pr.review_comments[1].author, "ghost");
        assert_eq!(pr.closes[0].number, 9);
    }

    #[test]
    fn a_commit_belongs_to_the_one_pull_request_that_can_have_brought_it_in() {
        let github = github(|_| {
            let pr = |number: u64, merged: bool, merge: &str, base: &str| {
                json!({ "number": number, "merged": merged,
                    "mergeCommit": { "oid": merge.repeat(40) },
                    "baseRepository": { "nameWithOwner": base } })
            };
            let answer = |nodes: Value| json!({ "associatedPullRequests": { "nodes": nodes } });
            let mut repository = serde_json::Map::new();
            for (digit, nodes) in [
                ("a", json!([pr(1, false, "f", "ana/app"), pr(2, true, "f", "Ana/App")])),
                ("b", json!([pr(3, true, "f", "ana/app"), pr(4, true, "b", "ana/app")])),
                ("c", json!([pr(5, true, "f", "ana/app"), pr(6, true, "e", "ana/app")])),
                ("d", json!([pr(7, true, "f", "luis/fork"), { "number": 8, "merged": true }])),
            ] {
                repository.insert(format!("c{}", digit.repeat(40)), answer(nodes));
            }
            Ok(json!({ "data": { "repository": repository } }))
        });
        let commits = ["a", "b", "c", "d"].map(|digit| digit.repeat(40).parse().unwrap());
        let found = github.numbers_for_commits(&commits).found;
        assert_eq!(found.into_iter().collect::<Vec<_>>(), [(commits[0], 2), (commits[1], 4)]);
    }

    #[test]
    fn one_failed_request_does_not_spoil_the_others() {
        let github = github(|request| {
            if request["query"].as_str().unwrap().contains("p21:") {
                return Err(Error::Forge("slow down".to_owned()));
            }
            Ok(json!({ "data": { "repository": { "p1": { "number": 1 } } } }))
        });
        let answer = github.pull_requests(&(1..=25).collect::<Vec<_>>());
        assert_eq!(answer.found.len(), 1);
        assert!(answer.error.is_some());
    }

    #[test]
    fn serious_errors_are_reported() {
        let message = |ask| match github(ask).pull_requests(&[1]).error.unwrap() {
            Error::Forge(message) => message,
            other => panic!("{other}"),
        };
        let limited = message(|_| {
            Ok(json!({ "errors": [{ "type": "RATE_LIMITED", "message": "slow down" }] }))
        });
        assert_eq!(limited, "GitHub says: slow down");
        let hidden = message(|_| Ok(json!({ "data": { "repository": null } })));
        assert!(hidden.contains("ana/app"));
    }

    #[test]
    fn long_lists_are_asked_for_in_parts() {
        let github = github(|request| {
            let asked = request["query"].as_str().unwrap().matches("pullRequest(").count();
            assert!(asked <= 20, "{asked}");
            Ok(json!({ "data": { "repository": {} } }))
        });
        let numbers: Vec<u64> = (1..=45).collect();
        assert_eq!(github.pull_requests(&numbers).found.len(), 0);
    }
}
