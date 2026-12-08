//! The porter's pages (RFD 0019 M9, M13, M14; RFD 0008 I6 step 2).
//!
//! Plain HTML, every value escaped, nothing loaded from anywhere
//! (`crate::http::CSP`). Page `/` shows the terms in full, the operator
//! warning verbatim and set apart, the content ceiling, and what is recorded
//! and that it is permanent, then takes the DID (M13). `/callback` shows the
//! new pass, once, and the account's other live passes with "revoke these"
//! ticked (M14). `/passes` lists and revokes; `/revoke` takes a pass.

use crate::http::{escape, escape_into};
use crate::interface::Listed;

/// RFD 0005's F15, the content ceiling, verbatim.
pub const CONTENT_CEILING: &str = "F15. The content ceiling is R. (Author's proposal, not a ruling.) Outside it, even behind a posted edge: sexual content beyond implication; any sexual content involving children; sexual violence shown on the page; detailed dwelling on torture.";

/// What is recorded, after the terms' point 9 and RFD 0019 M14.
pub const RECORDED: &str = "If you sign in, the server records in its ledger, permanently: an account identifier, made at your first sign-in; the DID you sign in with, bound to that account for good; the version of the terms you accept, and when; and, for each pass, its hash, its expiry and its terms version. The porter keeps no token from your provider, and asks your provider to end the session it made.";

/// What a test instance's page also says (M13).
pub const TEST_INSTANCE: &str = "This is a test instance. Its records do not carry over to a served world, where you would enrol again.";

/// The operator warning: the terms' point 4, the line that begins `4. `,
/// verbatim (M13). `None` if the terms have no such point, and then page
/// `/` is not served.
pub fn operator_warning(terms: &str) -> Option<&str> {
    terms
        .lines()
        .find(|l| l.starts_with("4. "))
        .map(str::trim_end)
}

const HEAD: &str = "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>";
const STYLE: &str = "</title><style>body{font-family:sans-serif;max-width:46em;margin:2em auto;padding:0 1em;line-height:1.45}pre{white-space:pre-wrap;background:#f4f4f4;padding:1em}.warn{border:3px solid #a00;padding:1em;margin:1em 0}.pass{font-family:monospace;font-size:1.1em;background:#ffe;padding:1em;border:2px solid #880;word-break:break-all}</style></head><body>\n<h1>";
const TAIL: &str = "\n</body></html>\n";

fn frame(title: &str, body: &str) -> String {
    let mut out = String::with_capacity(
        HEAD.len() + STYLE.len() + TAIL.len() + 12 * title.len() + body.len() + 16,
    );
    out.push_str(HEAD);
    escape_into(&mut out, title);
    out.push_str(STYLE);
    escape_into(&mut out, title);
    out.push_str("</h1>\n");
    out.push_str(body);
    out.push_str(TAIL);
    out
}

/// A page of one message.
pub fn message(title: &str, text: &str) -> String {
    frame(title, &format!("<p>{}</p>", escape(text)))
}

/// Page `/` (M13).
pub fn index(terms_version: &str, terms: &str, warning: &str, form_token: &str) -> String {
    frame(
        "Downdelving: sign in",
        &format!(
            "<p>{test}</p>\n<h2>The terms, version {v}</h2>\n<pre>{terms}</pre>\n<div class=\"warn\"><h2>Operators, be warned</h2><p>{warning}</p></div>\n<h2>The content ceiling</h2>\n<p>{ceiling}</p>\n<h2>What is recorded</h2>\n<p>{recorded}</p>\n<h2>Sign in</h2>\n<form method=\"post\" action=\"/\">\n<input type=\"hidden\" name=\"form\" value=\"{token}\">\n<p><label>Your DID (<code>did:plc:</code>…) <input name=\"did\" size=\"40\" autocomplete=\"off\" required></label></p>\n<p><label><input type=\"radio\" name=\"terms\" value=\"accept\" required> I accept the terms, version {v}, shown above.</label><br>\n<label><input type=\"radio\" name=\"terms\" value=\"keep\"> I am renewing, and keep the version I accepted before.</label></p>\n<p><button type=\"submit\">Sign in at my provider</button></p>\n</form>\n<p><a href=\"/revoke\">Revoke a pass</a></p>",
            test = escape(TEST_INSTANCE),
            v = escape(terms_version),
            terms = escape(terms),
            warning = escape(warning),
            ceiling = escape(CONTENT_CEILING),
            recorded = escape(RECORDED),
            token = escape(form_token),
        ),
    )
}

/// Seconds since the Unix epoch as a UTC date and time.
pub fn utc(t: u64) -> String {
    let days = (t / 86_400) as i64;
    let secs = t % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        secs / 3600,
        (secs % 3600) / 60
    )
}

fn pass_rows(passes: &[Listed], ticked: bool) -> String {
    passes
        .iter()
        .map(|p| {
            format!(
                "<li><label><input type=\"checkbox\" name=\"tag\" value=\"{tag}\"{checked}> pass <code>{tag}</code>: issued {issued}, expires {expires}, terms version {terms}</label></li>",
                tag = escape(&p.tag),
                checked = if ticked { " checked" } else { "" },
                issued = utc(p.issued),
                expires = utc(p.expires),
                terms = escape(&p.terms),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `/callback` on success: the pass, once (M9, M14), and the account's
/// other live passes, ticked to be revoked, if a browser session was made.
///
/// The page holds the pass, so it is built in one buffer sized once, with
/// no copy of the pass made on the way, and is zeroed when the response
/// that carries it is dropped (`crate::http::Response`).
pub fn issued(pass: &str, expires: u64, others: Option<(&[Listed], &str)>) -> String {
    issued_sized(pass, expires, others).0
}

/// [`issued`], and the size its buffer was given.
fn issued_sized(pass: &str, expires: u64, others: Option<(&[Listed], &str)>) -> (String, usize) {
    let others = match others {
        Some(([], _)) => "<p>You have no other live passes.</p>".to_string(),
        Some((list, token)) => format!(
            "<h2>Your other live passes</h2>\n<form method=\"post\" action=\"/passes\">\n<input type=\"hidden\" name=\"form\" value=\"{}\">\n<ul>\n{}\n</ul>\n<p><button type=\"submit\">Revoke these</button></p>\n</form>",
            escape(token),
            pass_rows(list, true)
        ),
        None => "<p>Your other passes can be listed at <a href=\"/passes\">/passes</a> after your next sign-in.</p>".to_string(),
    };
    let before = format!(
        "<p>This is your new pass. It is shown once, here, and nowhere else: the porter does not keep it and cannot show it again. It expires {}. Whoever holds it can act as your account until then; revoke it at <a href=\"/revoke\">/revoke</a> if it is ever found where it should not be.</p>\n<p class=\"pass\">",
        utc(expires)
    );
    let after = "</p>\n";
    let last = "\n<p><a href=\"/passes\">Your passes</a> (for the next 10 minutes)</p>";
    let title = "Your pass";
    let size = HEAD.len()
        + STYLE.len()
        + TAIL.len()
        + 2 * title.len()
        + 16
        + before.len()
        + 6 * pass.len()
        + after.len()
        + others.len()
        + last.len();
    let mut out = String::with_capacity(size);
    out.push_str(HEAD);
    out.push_str(title);
    out.push_str(STYLE);
    out.push_str(title);
    out.push_str("</h1>\n");
    out.push_str(&before);
    escape_into(&mut out, pass);
    out.push_str(after);
    out.push_str(&others);
    out.push_str(last);
    out.push_str(TAIL);
    (out, size)
}

/// `/passes` (M9).
pub fn passes(list: &[Listed], form_token: &str) -> String {
    if list.is_empty() {
        return message("Your passes", "You have no live passes.");
    }
    frame(
        "Your passes",
        &format!(
            "<form method=\"post\" action=\"/passes\">\n<input type=\"hidden\" name=\"form\" value=\"{}\">\n<ul>\n{}\n</ul>\n<p><button type=\"submit\">Revoke the ticked passes</button></p>\n</form>",
            escape(form_token),
            pass_rows(list, false)
        ),
    )
}

/// `/revoke` (M9, M14): takes a pass.
pub fn revoke(form_token: &str) -> String {
    frame(
        "Revoke a pass",
        &format!(
            "<p>Paste a pass to revoke it. No sign-in is needed: holding a pass is what proves it.</p>\n<form method=\"post\" action=\"/revoke\">\n<input type=\"hidden\" name=\"form\" value=\"{}\">\n<p><input name=\"pass\" size=\"70\" autocomplete=\"off\" required></p>\n<p><button type=\"submit\">Revoke it</button></p>\n</form>",
            escape(form_token)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_warning_is_point_4_verbatim() {
        let terms = "# Terms\n\n3. Who.\n4. **Operators, be warned** (the project owner's words): \"x\".\n5. What.\n";
        assert_eq!(
            operator_warning(terms),
            Some("4. **Operators, be warned** (the project owner's words): \"x\".")
        );
        assert_eq!(operator_warning("1. a\n2. b\n"), None);
    }

    #[test]
    fn page_index_shows_everything_m13_asks_escaped() {
        let page = index("1", "<script>terms</script>", "4. warn", "tok");
        assert!(page.contains("&lt;script&gt;terms&lt;/script&gt;"));
        assert!(!page.contains("<script>"));
        assert!(page.contains("4. warn"));
        assert!(page.contains("The content ceiling is R."));
        assert!(page.contains("permanently"));
        assert!(page.contains(TEST_INSTANCE));
        assert!(page.contains("value=\"tok\""));
    }

    #[test]
    fn the_pass_page_is_one_buffer_never_grown() {
        let page = issued("ddpass1_abc<", 0, None);
        assert!(page.contains("<p class=\"pass\">ddpass1_abc&lt;</p>"));
        assert!(page.starts_with("<!DOCTYPE html>") && page.contains("<h1>Your pass</h1>"));
        assert_eq!(frame("t", "b"), format!("{HEAD}t{STYLE}t</h1>\nb{TAIL}"));
        // What is written fits in what was reserved, so the buffer never
        // grew, even for a pass of characters escaped at their longest.
        let listed = [Listed {
            tag: "abcdefgh".into(),
            issued: 0,
            expires: 0,
            terms: "1".into(),
        }];
        let none: &[Listed] = &[];
        for (pass, others) in [
            ("ddpass1_abc<", None),
            ("&&&&&&&&&&&&&&&&&&&&", None),
            ("ddpass1_x", Some((&listed[..], "tok"))),
            ("ddpass1_x", Some((none, "tok"))),
        ] {
            let (page, size) = issued_sized(pass, 0, others);
            assert!(page.len() <= size, "{} > {size}", page.len());
        }
    }

    /// No page sets a referrer policy of its own (a `<meta
    /// name="referrer">` or a `referrer` attribute), which would override
    /// the header's `same-origin` (`crate::http::REFERRER_POLICY`) and could
    /// make the browser send `Origin: null` with the porter's own forms.
    #[test]
    fn no_page_sets_its_own_referrer_policy() {
        let listed = [Listed {
            tag: "abcdefgh".into(),
            issued: 0,
            expires: 0,
            terms: "1".into(),
        }];
        for page in [
            index("1", "terms", "4. warn", "tok"),
            issued("ddpass1_x", 0, Some((&listed[..], "tok"))),
            passes(&listed, "tok"),
            revoke("tok"),
            message("t", "m"),
        ] {
            let lower = page.to_ascii_lowercase();
            assert!(!lower.contains("referrer"), "{page}");
            assert!(!lower.contains("rel=\"noreferrer"), "{page}");
        }
    }

    #[test]
    fn the_ceiling_is_f15_in_full() {
        assert!(CONTENT_CEILING.contains("(Author's proposal, not a ruling.)"));
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_765_000_000), "2025-12-06 05:46 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00 UTC");
    }
}
