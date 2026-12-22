//! The porter's pages (RFD 0019 M9, M13, M14; RFD 0008 I6 step 2).
//!
//! Plain HTML, every value escaped, nothing loaded from anywhere
//! (`crate::http::CSP`). Page `/` shows the terms in full, the operator
//! warning verbatim and set apart, the content ceiling, and what is recorded
//! and that it is permanent, then takes the DID (M13). `/callback` shows the
//! new pass, once, and the account's other live passes with "revoke these"
//! ticked (M14). `/passes` lists and revokes; `/revoke` takes a pass.
//!
//! The terms are Markdown. [`terms_html`] renders the little of it they use
//! (headings, paragraphs, numbered and bulleted lists, `**strong**`,
//! `*emphasis*` and `` `code` ``) and escapes every character of the text:
//! the only markup on the page is what the renderer writes itself, and no
//! HTML in the terms ever passes through.

use crate::http::{escape, escape_into};
use crate::interface::Listed;

/// The content ceiling: RFD 0005's F15, its heading and its list as written
/// there, cited on the page as "RFD 0005, F15".
///
/// F15 also carries the label "(Author's proposal, not a ruling.)". That
/// says how the absolute came into RFD 0005, which is committed: the
/// project owner approved it with the ceiling of R as one of the four
/// defaults put to him (its front matter, and the owner record's "Approval
/// of RFD 0005"). M13 asks the page for the ceiling, not for F15 verbatim,
/// and on the page where the terms are accepted the label would read as if
/// the ceiling were not in force, so it is left out.
pub const CONTENT_CEILING: &str = "The content ceiling is R. Outside it, even behind a posted edge: sexual content beyond implication; any sexual content involving children; sexual violence shown on the page; detailed dwelling on torture.";

/// What is recorded, after the terms' point 9 and RFD 0019 M14.
pub const RECORDED: &str = "If you sign in, the server records in its ledger, permanently: an account identifier, made at your first sign-in; the DID you sign in with, bound to that account for good; the version of the terms you accept, and when; and, for each pass, its hash, its expiry and its terms version. The porter keeps no token from your provider, and asks your provider to end the session it made.";

/// What a test instance's page also says (M13).
pub const TEST_INSTANCE: &str = "This is a test instance. Its records do not carry over to a served world, where you would enroll again.";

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
const STYLE: &str = "</title><style>body{font-family:sans-serif;max-width:46em;margin:2em auto;padding:0 1em;line-height:1.45}pre{white-space:pre-wrap;background:#f4f4f4;padding:1em}.warn{border:3px solid #a00;padding:1em;margin:1em 0}li.warn{list-style-position:inside}.pass{font-family:monospace;font-size:1.1em;background:#ffe;padding:1em;border:2px solid #880;word-break:break-all}</style></head><body>\n<h1>";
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

/// The Markdown block a line of the terms is in.
enum Block {
    None,
    Para(Vec<String>),
    /// A list: whether it is numbered, and its items, each its number, its
    /// first line as written, and its text.
    List(bool, Vec<(Option<String>, String, String)>),
}

/// A numbered item's number and text: `12. text`.
fn numbered(line: &str) -> Option<(&str, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    line[digits..]
        .strip_prefix(". ")
        .map(|rest| (&line[..digits], rest))
}

/// A heading's level and text: `## text`.
fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    line[level..].strip_prefix(' ').map(|t| (level, t.trim()))
}

/// Writes `text`'s inline Markdown, escaped: `` `code` ``, `**strong**`
/// and `*emphasis*`. A marker with no partner is written as it stands, and
/// so is a `*` inside a word (`2*3*4`): emphasis opens only on a `*` not
/// preceded by a letter or digit, and closes only on one not followed by
/// one.
fn inline(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(i) = rest.find(['`', '*']) {
        escape_into(out, &rest[..i]);
        // The character before the marker, in `text` (`rest` ends it).
        let before = text[..text.len() - rest.len() + i].chars().next_back();
        let at = &rest[i..];
        if let Some(after) = at.strip_prefix('`') {
            if let Some(j) = after.find('`').filter(|&j| j > 0) {
                out.push_str("<code>");
                escape_into(out, &after[..j]);
                out.push_str("</code>");
                rest = &after[j + 1..];
            } else {
                out.push('`');
                rest = after;
            }
        } else if let Some(after) = at.strip_prefix("**") {
            if let Some(j) = after.find("**").filter(|&j| j > 0) {
                out.push_str("<strong>");
                inline(out, &after[..j]);
                out.push_str("</strong>");
                rest = &after[j + 2..];
            } else {
                out.push_str("**");
                rest = after;
            }
        } else {
            let after = &at[1..];
            let closes = after.find('*').filter(|&j| {
                j > 0
                    && !before.is_some_and(char::is_alphanumeric)
                    && !after.starts_with(char::is_whitespace)
                    && !after[..j].ends_with(char::is_whitespace)
                    && !after[j + 1..].starts_with(char::is_alphanumeric)
            });
            if let Some(j) = closes {
                out.push_str("<em>");
                inline(out, &after[..j]);
                out.push_str("</em>");
                rest = &after[j + 1..];
            } else {
                out.push('*');
                rest = after;
            }
        }
    }
    escape_into(out, rest);
}

/// Writes `block` out. `warning` is the first line of the item still to be
/// boxed, taken when it is, so at most one item is.
fn flush(out: &mut String, block: &mut Block, warning: &mut Option<&str>) {
    match std::mem::replace(block, Block::None) {
        Block::None => {}
        Block::Para(lines) => {
            out.push_str("<p>");
            inline(out, &lines.join(" "));
            out.push_str("</p>\n");
        }
        Block::List(ordered, items) => {
            out.push_str(if ordered { "<ol>\n" } else { "<ul>\n" });
            for (number, first, text) in items {
                out.push_str("<li");
                if let Some(n) = &number {
                    // Digits only (`numbered`), so nothing to escape.
                    out.push_str(" value=\"");
                    out.push_str(n);
                    out.push('"');
                }
                if number.as_deref() == Some("4") && *warning == Some(first.as_str()) {
                    out.push_str(" class=\"warn\"");
                    *warning = None;
                }
                out.push('>');
                inline(out, &text);
                out.push_str("</li>\n");
            }
            out.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
        }
    }
}

/// The terms, rendered from their Markdown, in full and escaped. The first
/// list item numbered 4 whose first line is `warning` (point 4,
/// [`operator_warning`]) is set apart in place, in a box, so the page shows
/// it verbatim and once; a later repeat of the line is not boxed.
/// Headings start at `<h3>`, under the page's own.
pub fn terms_html(terms: &str, warning: &str) -> String {
    let mut out = String::with_capacity(terms.len() * 2);
    let mut block = Block::None;
    let warning = &mut Some(warning);
    for line in terms.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            flush(&mut out, &mut block, warning);
            continue;
        }
        if let Some((level, text)) = heading(line) {
            flush(&mut out, &mut block, warning);
            let h = (level + 2).min(6);
            out.push_str(&format!("<h{h}>"));
            inline(&mut out, text);
            out.push_str(&format!("</h{h}>\n"));
            continue;
        }
        let item = match numbered(line) {
            Some((n, text)) => Some((true, Some(n.to_string()), text)),
            None => ["- ", "* "]
                .iter()
                .find_map(|m| line.strip_prefix(m))
                .map(|text| (false, None, text)),
        };
        if let Some((ordered, number, text)) = item {
            if !matches!(&block, Block::List(o, _) if *o == ordered) {
                flush(&mut out, &mut block, warning);
                block = Block::List(ordered, Vec::new());
            }
            if let Block::List(_, items) = &mut block {
                items.push((number, line.to_string(), text.trim().to_string()));
            }
            continue;
        }
        match &mut block {
            Block::Para(lines) => lines.push(line.trim().to_string()),
            Block::List(_, items) => {
                if let Some((_, _, text)) = items.last_mut() {
                    text.push(' ');
                    text.push_str(line.trim());
                }
            }
            Block::None => block = Block::Para(vec![line.trim().to_string()]),
        }
    }
    flush(&mut out, &mut block, warning);
    out
}

/// Page `/` (M13).
pub fn index(terms_version: &str, terms: &str, warning: &str, form_token: &str) -> String {
    frame(
        "Downdelving: sign in",
        &format!(
            "<p>{test}</p>\n<h2>The terms, version {v}</h2>\n{terms}<h2>The content ceiling (RFD 0005, F15)</h2>\n<p>{ceiling}</p>\n<h2>What is recorded</h2>\n<p>{recorded}</p>\n<h2>Sign in</h2>\n<form method=\"post\" action=\"/\">\n<input type=\"hidden\" name=\"form\" value=\"{token}\">\n<p><label>Your DID (<code>did:plc:</code>…) <input name=\"did\" size=\"40\" autocomplete=\"off\" required></label></p>\n<p><label><input type=\"radio\" name=\"terms\" value=\"accept\" required> I accept the terms, version {v}, shown above.</label><br>\n<label><input type=\"radio\" name=\"terms\" value=\"keep\"> I am renewing, and keep the version I accepted before.</label></p>\n<p><button type=\"submit\">Sign in at my provider</button></p>\n</form>\n<p><a href=\"/revoke\">Revoke a pass</a></p>",
            test = escape(TEST_INSTANCE),
            v = escape(terms_version),
            terms = terms_html(terms, warning),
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

    /// Terms shaped like `rfd`'s `terms-1.md`, with markup and entities.
    const TERMS: &str = "# Contribution terms, version 1\n\nPart of RFD 0008. It is <b>not</b> legal advice & makes no claim.\n\n1. **What you offer.** Code under the Unlicense; every file in `world` is content.\n2. **Who.** The agent's operator, \"bound\" <too>.\n4. **Operators, be warned** (the project owner's words): \"whatever context the agent has <available> & more. This is public, after all.\"\n5. **What is refused.** *Wording* copied\n   from a work under copyright.\n\nAccepting this version means you have been shown it in full.\n";

    fn page() -> String {
        let warning = operator_warning(TERMS).unwrap();
        index("1", TERMS, warning, "tok")
    }

    #[test]
    fn page_index_shows_everything_m13_asks_escaped() {
        let page = index("1", "<script>terms</script>", "4. warn", "tok");
        assert!(page.contains("&lt;script&gt;terms&lt;/script&gt;"));
        assert!(!page.contains("<script>"));
        let page = index("1", "1. a\n4. warn\n", "4. warn", "tok");
        assert!(page.contains("<li value=\"4\" class=\"warn\">warn</li>"));
        assert!(page.contains("The content ceiling is R."));
        assert!(page.contains("permanently"));
        assert!(page.contains(TEST_INSTANCE));
        assert!(page.contains("value=\"tok\""));
    }

    #[test]
    fn the_terms_are_rendered_and_every_character_escaped() {
        let page = page();
        let terms = terms_html(TERMS, operator_warning(TERMS).unwrap());
        assert!(terms.starts_with("<h3>Contribution terms, version 1</h3>\n"));
        assert!(terms.contains(
            "<p>Part of RFD 0008. It is &lt;b&gt;not&lt;/b&gt; legal advice &amp; makes no claim.</p>"
        ));
        assert!(terms.contains("<ol>\n<li value=\"1\"><strong>What you offer.</strong> Code under the Unlicense; every file in <code>world</code> is content.</li>"));
        assert!(terms.contains(
            "<li value=\"2\"><strong>Who.</strong> The agent&#39;s operator, &quot;bound&quot; &lt;too&gt;.</li>"
        ));
        // A continuation line joins its item.
        assert!(terms.contains(
            "<li value=\"5\"><strong>What is refused.</strong> <em>Wording</em> copied from a work under copyright.</li>\n</ol>\n"
        ));
        assert!(
            terms
                .ends_with("<p>Accepting this version means you have been shown it in full.</p>\n")
        );
        for raw in ["<b>", "<too>", "<available>", "& more", "\"bound\""] {
            assert!(!page.contains(raw), "{raw} is not escaped");
        }
        for marker in ["**", "`", "# ", "\n1. ", "*Wording*"] {
            assert!(!page.contains(marker), "{marker:?} is on the page");
        }
    }

    #[test]
    fn the_warning_is_set_apart_once_in_place() {
        let page = page();
        assert_eq!(page.matches("Operators, be warned").count(), 1, "{page}");
        assert_eq!(page.matches("class=\"warn\"").count(), 1);
        assert!(page.contains("<li value=\"4\" class=\"warn\"><strong>Operators, be warned</strong> (the project owner&#39;s words): &quot;whatever context the agent has &lt;available&gt; &amp; more. This is public, after all.&quot;</li>"));
    }

    #[test]
    fn unpartnered_markers_are_written_as_they_stand() {
        let mut out = String::new();
        inline(&mut out, "a ** b ` c * d 2*3 <x>");
        assert_eq!(out, "a ** b ` c * d 2*3 &lt;x&gt;");
        let mut out = String::new();
        inline(&mut out, "**`<i>`** *a <b>*");
        assert_eq!(
            out,
            "<strong><code>&lt;i&gt;</code></strong> <em>a &lt;b&gt;</em>"
        );
        assert_eq!(
            terms_html("- a\n- `b`\n\n####### c\n", ""),
            "<ul>\n<li>a</li>\n<li><code>b</code></li>\n</ul>\n<p>####### c</p>\n"
        );
    }

    #[test]
    fn only_the_first_point_4_is_boxed() {
        // A repeat of the line, in a later list, is not boxed again.
        let terms = "1. a\n4. warn\n\nText.\n\n4. warn\n";
        let html = terms_html(terms, operator_warning(terms).unwrap());
        assert_eq!(html.matches("class=\"warn\"").count(), 1, "{html}");
        assert!(html.starts_with(
            "<ol>\n<li value=\"1\">a</li>\n<li value=\"4\" class=\"warn\">warn</li>\n</ol>\n"
        ));
        assert!(html.ends_with("<ol>\n<li value=\"4\">warn</li>\n</ol>\n"));
        // Nor is an item of another number, or a bullet, with the same text.
        assert_eq!(
            terms_html("- 4. warn\n5. x\n", "4. warn"),
            "<ul>\n<li>4. warn</li>\n</ul>\n<ol>\n<li value=\"5\">x</li>\n</ol>\n"
        );
    }

    #[test]
    fn a_star_inside_a_word_is_literal() {
        let cases = [
            ("2*3*4", "2*3*4"),
            ("a*b* c", "a*b* c"),
            ("*a*b", "*a*b"),
            ("x *a* y", "x <em>a</em> y"),
            ("(*a*).", "(<em>a</em>)."),
            ("*a*", "<em>a</em>"),
            ("**a** and 2*3", "<strong>a</strong> and 2*3"),
            ("**2*3*4**", "<strong>2*3*4</strong>"),
            ("é*a*", "é*a*"),
            ("*a*é", "*a*é"),
            ("<*a*>&2*<b>*3", "&lt;<em>a</em>&gt;&amp;2*&lt;b&gt;*3"),
        ];
        for (text, want) in cases {
            let mut out = String::new();
            inline(&mut out, text);
            assert_eq!(out, want, "{text}");
        }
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
    fn the_ceiling_is_f15_without_its_provenance_label() {
        let page = page();
        assert!(page.contains("<h2>The content ceiling (RFD 0005, F15)</h2>"));
        assert!(page.contains(&escape(CONTENT_CEILING)));
        assert!(CONTENT_CEILING.ends_with("detailed dwelling on torture."));
        assert!(!page.contains("not a ruling"));
        assert!(!page.contains("proposal"));
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_765_000_000), "2025-12-06 05:46 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00 UTC");
    }
}
