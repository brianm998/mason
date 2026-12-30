// SPDX-License-Identifier: GPL-3.0-or-later

//! The line that credits a commit to the model that wrote it (task 4741, decision 4413):
//! `Co-Authored-By: GPT-6.3-Astra <noreply@openai.com>`.

/// The trailer's key.
pub const KEY: &str = "Co-Authored-By";

/// The name and email a commit is credited to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credit {
    name: String,
    email: String,
}

impl Credit {
    /// Refuses an empty part, and a newline, `<` or `>` in either.
    pub fn new(name: &str, email: &str) -> Result<Credit, String> {
        let (name, email) = (name.trim(), email.trim());
        for (what, v) in [("name", name), ("email", email)] {
            if v.is_empty() {
                return Err(format!("the {what} is empty"));
            }
            if v.contains(['<', '>']) || v.chars().any(char::is_control) {
                return Err(format!("the {what} holds a newline, `<` or `>`"));
            }
        }
        if email.contains(char::is_whitespace) || !email.contains('@') {
            return Err(format!("{email:?} is not an email address"));
        }
        Ok(Credit {
            name: name.into(),
            email: email.into(),
        })
    }

    /// `Name <email>`.
    pub fn parse(value: &str) -> Result<Credit, String> {
        let (name, email) = value
            .trim()
            .strip_suffix('>')
            .and_then(|v| v.rsplit_once('<'))
            .ok_or_else(|| format!("{value:?} is not of the form `Name <email>`"))?;
        Credit::new(name, email)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn email(&self) -> &str {
        &self.email
    }

    /// `Name <email>`.
    pub fn value(&self) -> String {
        format!("{} <{}>", self.name, self.email)
    }

    /// The whole trailer line.
    pub fn line(&self) -> String {
        format!("{KEY}: {}", self.value())
    }
}

/// How a session that may write is told to sign its commits. Set on the adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Signing {
    /// The project wants no such lines (`commit_credit = "off"`).
    Off,
    /// The account names no credit: the adapter does what its CLI needs by itself.
    #[default]
    Own,
    /// The account's own line.
    As(Credit),
}

/// Which co-author trailers count for a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// The account's own line.
    Exact(Credit),
    /// The vendor's email with a model's name. `bare` is the CLI's name, which counts only
    /// when MASON does not know the run's model.
    Vendor {
        email: &'static str,
        bare: &'static str,
        model_known: bool,
    },
}

impl Wanted {
    pub fn accepts(&self, c: &Credit) -> bool {
        match self {
            Wanted::Exact(want) => c == want,
            Wanted::Vendor {
                email,
                bare,
                model_known,
            } => c.email == *email && (!model_known || c.name != *bare),
        }
    }
}

/// What a session whose CLI does not add the line by itself is told.
pub fn instruction(credit: &Credit) -> String {
    format!(
        "End every git commit message you write, merge commits included, with the line \
         `{}` in the same trailer block as `Signed-off-by`. Keep the trailers already there, \
         never add the same line twice, and do not rewrite existing commits to add it.",
        credit.line()
    )
}

/// The `git log` argument [`parse_log`] reads. git finds the trailers, not a text match here.
pub const LOG_FORMAT: &str =
    "--format=%H%x1f%P%x1f%s%x1f%(trailers:key=Co-Authored-By,valueonly,separator=%x1d)%x1e";

/// One commit of a [`LOG_FORMAT`] log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    /// Two or more parents.
    pub merge: bool,
    pub subject: String,
    /// The values of its co-author trailers that read as `Name <email>`.
    pub credits: Vec<Credit>,
}

/// The commits of a [`LOG_FORMAT`] log, in the log's order.
pub fn parse_log(out: &str) -> Vec<Commit> {
    out.split('\u{1e}')
        .filter_map(|r| {
            let mut f = r.trim_start_matches(['\n', '\r']).split('\u{1f}');
            let hash = f.next().filter(|h| !h.is_empty())?.to_string();
            let merge = f.next()?.split_whitespace().count() > 1;
            let subject = f.next()?.to_string();
            let credits = f
                .next()?
                .split('\u{1d}')
                .filter_map(|v| Credit::parse(v).ok())
                .collect();
            Some(Commit {
                hash,
                merge,
                subject,
                credits,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_reads_back_and_bad_parts_are_refused() {
        let c = Credit::parse(" Qwen4-35B-A3B <noreply@qwen.ai> ").unwrap();
        assert_eq!(c.line(), "Co-Authored-By: Qwen4-35B-A3B <noreply@qwen.ai>");
        for bad in [
            "",
            "Qwen",
            "<a@b>",
            "Qwen <>",
            "Qwen <not-an-email>",
            "a\nb <a@b>",
            "a<b <a@b>",
            "a <a@b>>",
        ] {
            assert!(Credit::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_vendors_bare_name_counts_only_for_an_unknown_model() {
        let want = |model_known| Wanted::Vendor {
            email: "noreply@openai.com",
            bare: "Codex",
            model_known,
        };
        let c = |v: &str| Credit::parse(v).unwrap();
        assert!(want(true).accepts(&c("GPT-6-Luna <noreply@openai.com>")));
        assert!(!want(true).accepts(&c("Codex <noreply@openai.com>")));
        assert!(want(false).accepts(&c("Codex <noreply@openai.com>")));
        assert!(!want(false).accepts(&c("GPT-6-Luna <noreply@anthropic.com>")));
    }

    #[test]
    fn a_log_gives_each_commits_credits() {
        let out = "aaa\u{1f}p\u{1f}one\u{1f}A <a@x>\u{1d}B <b@x>\u{1e}\n\
                   bbb\u{1f}p q\u{1f}merge\u{1f}\u{1e}\n";
        let v = parse_log(out);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].credits.len(), 2);
        assert!(!v[0].merge);
        assert!(v[1].merge && v[1].credits.is_empty());
    }
}
