// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason task submit <branch>` (task 2202): argument parsing and what the CLI says.
//! The daemon fetches the branch and does the refusing (not pushed, already merged, a task's own
//! branch); this module only turns the command line into the request.

use serde_json::{json, Value};

pub const USAGE: &str = "usage: mason task submit <branch> --project P [--title T] [--body-file F] [--review|--no-review]";

/// A parsed `mason task submit`.
#[derive(Debug, PartialEq, Eq)]
pub struct Submit {
    pub branch: String,
    pub project: Option<String>,
    pub title: Option<String>,
    pub body_file: Option<String>,
    /// `--no-review` is `false` (the owner's alone); the default is `true`.
    pub review: bool,
}

/// The arguments after `mason task submit`.
pub fn parse(args: &[String]) -> Result<Submit, String> {
    let (mut branch, mut project, mut title, mut body_file) = (None, None, None, None);
    let (mut review, mut no_review) = (false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--project" => project = Some(value("--project")?),
            "--title" => title = Some(value("--title")?),
            "--body-file" => body_file = Some(value("--body-file")?),
            "--review" => review = true,
            "--no-review" => no_review = true,
            f if f.starts_with("--") => return Err(format!("unknown option {f}\n{USAGE}")),
            _ if branch.is_none() => branch = Some(a.clone()),
            extra => return Err(format!("unexpected argument {extra:?}\n{USAGE}")),
        }
    }
    if review && no_review {
        return Err("--review and --no-review contradict each other".into());
    }
    let branch = branch.ok_or_else(|| format!("give the branch to submit\n{USAGE}"))?;
    Ok(Submit {
        branch,
        project,
        title,
        body_file,
        review: !no_review,
    })
}

/// The request the daemon takes.
pub fn request(s: &Submit, project: &str, body: &str) -> Value {
    json!({
        "project": project,
        "branch": s.branch,
        "title": s.title,
        "body": body,
        "review": s.review,
    })
}

/// What it prints when the task is made.
pub fn done(r: &Value, project: &str) -> String {
    format!(
        "Submitted branch {} as task #{} in {project}: it starts at the test step{}",
        r["branch"].as_str().unwrap_or("?"),
        r["task"],
        if r["review"].as_bool() == Some(false) {
            " and skips review"
        } else {
            ""
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_branch_and_options_are_read_in_any_order() {
        let s = parse(&v(&[
            "--project",
            "star",
            "fix/x",
            "--title",
            "T",
            "--body-file",
            "b.md",
        ]))
        .unwrap();
        assert_eq!(
            s,
            Submit {
                branch: "fix/x".into(),
                project: Some("star".into()),
                title: Some("T".into()),
                body_file: Some("b.md".into()),
                review: true,
            }
        );
    }

    #[test]
    fn no_review_is_the_only_way_to_skip_it() {
        assert!(!parse(&v(&["b", "--no-review"])).unwrap().review);
        assert!(parse(&v(&["b", "--review"])).unwrap().review);
        assert!(parse(&v(&["b"])).unwrap().review);
        assert!(parse(&v(&["b", "--review", "--no-review"]))
            .unwrap_err()
            .contains("contradict"));
    }

    #[test]
    fn a_missing_or_extra_argument_is_refused_with_the_usage() {
        assert!(parse(&[]).unwrap_err().contains("give the branch"));
        assert!(parse(&v(&["a", "b"]))
            .unwrap_err()
            .contains("unexpected argument"));
        assert!(parse(&v(&["a", "--title"]))
            .unwrap_err()
            .contains("needs a value"));
        let e = parse(&v(&["a", "--force"])).unwrap_err();
        assert!(e.contains("unknown option --force") && e.contains(USAGE));
    }

    #[test]
    fn the_request_and_the_answer() {
        let s = parse(&v(&["b", "--no-review"])).unwrap();
        let q = request(&s, "p", "text");
        assert_eq!(
            (q["project"].as_str(), q["review"].as_bool()),
            (Some("p"), Some(false))
        );
        let line = done(&json!({"task": 7, "branch": "b", "review": false}), "p");
        assert!(line.contains("#7") && line.ends_with("skips review"));
    }
}
