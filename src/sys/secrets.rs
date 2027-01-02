//! Telling a copied key or token from any other text, so that the clipboard history can leave it out.
//!
//! Only what cannot be mistaken: a private key with its bytes, or one single word that begins as the keys of a service do, is as
//! long as they are and is made of the same signs. How random a text looks says nothing here: a commit's hash and a UUID look
//! just as random. All of it is pure, and what was looked at goes nowhere, the log least of all.

/// The keys of a service: one word, `starts` and then at least `least` letters, digits and signs of `also`.
struct Keys {
    starts: &'static [&'static str],
    least: usize,
    also: &'static str,
    /// Small and capital letters are both in every one of them. Asked for where words with dashes could begin the same.
    mixed: bool,
}

const fn keys(starts: &'static [&'static str], least: usize, also: &'static str, mixed: bool) -> Keys {
    Keys { starts, least, also, mixed }
}

/// As the services describe their keys themselves, or a little shorter than any they give out.
const KNOWN: [Keys; 23] = [
    // GitHub, GitLab.
    keys(&["ghp_", "gho_", "ghu_", "ghs_", "ghr_"], 36, "_-.", false),
    keys(&["github_pat_"], 60, "_", false),
    keys(&["glpat-", "gldt-", "glrt-", "glcbt-", "glptt-", "glft-", "glsoat-", "glagent-", "gloas-"], 20, "_-.", true),
    // AWS: the key's ID is always 20 long (see `is_key`), and has no small letters.
    keys(&["AKIA", "ASIA"], 16, "", false),
    // Stripe. What begins with pk_ is meant to be seen.
    keys(&["sk_live_", "sk_test_", "rk_live_", "rk_test_", "whsec_"], 24, "", false),
    // Slack.
    keys(&["xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-", "xoxc-", "xoxd-", "xoxe-", "xoxe.xox", "xapp-"], 30, "-_.%", false),
    // Anthropic, OpenAI and OpenRouter; then "sk-" alone, as OpenAI's were and DeepSeek's are: no dashes, so no words.
    keys(&["sk-ant-"], 60, "_-", true),
    keys(&["sk-proj-", "sk-svcacct-", "sk-admin-"], 40, "_-", true),
    keys(&["sk-or-v1-"], 40, "", false),
    keys(&["sk-"], 32, "", false),
    // Google: an API key, a sign-in client's secret, and what such a client is let in with.
    keys(&["AIza"], 35, "_-", true),
    keys(&["GOCSPX-"], 24, "_-", true),
    keys(&["ya29."], 60, "_-.", true),
    // Groq, xAI, Perplexity, Hugging Face.
    keys(&["gsk_", "xai-", "pplx-"], 40, "", true),
    keys(&["hf_"], 34, "", true),
    // Where packages are published: npm, PyPI, Docker.
    keys(&["npm_"], 36, "", true),
    keys(&["pypi-AgE"], 50, "_-", true),
    keys(&["dckr_pat_"], 24, "_-", true),
    // DigitalOcean, Shopify, SendGrid.
    keys(&["dop_v1_", "doo_v1_", "dor_v1_"], 64, "", false),
    keys(&["shpat_", "shpss_", "shpca_", "shppa_"], 32, "", false),
    keys(&["SG."], 60, "_-.", true),
    // Atlassian, Linear.
    keys(&["ATATT3"], 60, "_-=", true),
    keys(&["lin_api_"], 32, "", true),
];

/// Whether a copied text is clearly a secret.
pub fn is_secret(text: &str) -> bool {
    has_private_key(text) || is_key(text)
}

/// The text is one key and nothing else; quotes around it do not matter.
fn is_key(text: &str) -> bool {
    let word = text.trim().trim_matches(['"', '\'', '`']);
    if word.starts_with("AKIA") || word.starts_with("ASIA") {
        return word.len() == 20 && !word.bytes().any(|b| b.is_ascii_lowercase()) && KNOWN.iter().any(|k| k.fits(word));
    }
    KNOWN.iter().any(|k| k.fits(word))
}

impl Keys {
    fn fits(&self, word: &str) -> bool {
        self.starts.iter().filter_map(|s| word.strip_prefix(s)).any(|rest| {
            let has = |f: fn(&u8) -> bool| rest.bytes().any(|b| f(&b));
            rest.len() >= self.least
                && rest.bytes().all(|b| b.is_ascii_alphanumeric() || self.also.as_bytes().contains(&b))
                // A name made of words has no digits; "ghp_xxxx…" in a manual is no key either.
                && has(u8::is_ascii_digit)
                && (!self.mixed || has(u8::is_ascii_lowercase) && has(u8::is_ascii_uppercase))
        })
    }
}

/// Whether a private key is in the text: the line it begins with, and its bytes after that. A text that only speaks of such a
/// line, or has dots where the bytes would be, is none.
fn has_private_key(text: &str) -> bool {
    const DASHES: &str = "-----";
    /// Bytes as letters, this many in a row: less than one line of any key.
    const RUN: usize = 40;
    text.split("-----BEGIN ").skip(1).any(|after| {
        let Some((what, rest)) = after.split_once(DASHES) else { return false };
        let private = what.len() < 40 && (what.ends_with("PRIVATE KEY") || what.ends_with("PRIVATE KEY BLOCK"));
        let bytes = rest.split(DASHES).next().unwrap_or("");
        private && bytes.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))).any(|run| run.len() >= RUN)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` made-up signs out of `from`, all of them used. Every key here is put together from its pieces, so that none is in
    /// this file as a whole.
    fn some(from: &str, n: usize) -> String {
        from.chars().cycle().take(n).collect()
    }

    /// Small letters, capitals and digits.
    fn mix(n: usize) -> String {
        some("a7Kq2ZxW9mB4", n)
    }

    fn hex(n: usize) -> String {
        some("0f3a9c71be", n)
    }

    #[test]
    fn keys_of_services_are_told() {
        let all = [
            ("GitHub", ["gh", "p_"].concat() + &mix(36)),
            ("GitHub, an app's", ["gh", "s_"].concat() + &mix(36)),
            ("GitHub, for some repositories", ["github", "_pat_"].concat() + &mix(22) + "_" + &mix(59)),
            ("GitLab", ["gl", "pat-"].concat() + &mix(20)),
            ("GitLab, a newer one", ["gl", "pat-"].concat() + &mix(27) + ".01." + &mix(9)),
            ("AWS", ["AK", "IA"].concat() + &some("Q7ZB2XWK", 16)),
            ("AWS, for a while", ["AS", "IA"].concat() + &some("Q7ZB2XWK", 16)),
            ("Stripe", ["sk", "_live_"].concat() + &mix(24)),
            ("Stripe, a longer one", ["rk", "_live_"].concat() + &mix(99)),
            ("Slack, a bot's", ["xo", "xb-"].concat() + &some("123456789", 12) + "-" + &some("987654321", 13) + "-" + &mix(24)),
            ("Slack, a user's", ["xo", "xp-"].concat() + &some("123456789", 12) + "-" + &some("987654321", 12) + "-" + &hex(32)),
            ("Slack, an app's", ["xa", "pp-1-"].concat() + &some("A0B1C2", 11) + "-" + &some("123456789", 13) + "-" + &hex(64)),
            ("OpenAI", ["sk", "-proj-"].concat() + &mix(70) + "_-" + &mix(70)),
            ("OpenAI, an older one", ["sk", "-"].concat() + &mix(48)),
            ("Anthropic", ["sk", "-ant-", "api03-"].concat() + &mix(80) + "-" + &mix(10) + "AA"),
            ("OpenRouter", ["sk", "-or-v1-"].concat() + &hex(64)),
            ("DeepSeek", ["sk", "-"].concat() + &hex(32)),
            ("Google", ["AI", "za"].concat() + &mix(35)),
            ("Google, a client's", ["GOC", "SPX-"].concat() + &mix(28)),
            ("Google, let in", ["ya", "29."].concat() + &mix(120)),
            ("Groq", ["gs", "k_"].concat() + &mix(52)),
            ("Hugging Face", ["h", "f_"].concat() + &mix(34)),
            ("npm", ["np", "m_"].concat() + &mix(36)),
            ("PyPI", ["pypi", "-AgEI"].concat() + &mix(150)),
            ("Docker", ["dckr", "_pat_"].concat() + &mix(27)),
            ("DigitalOcean", ["dop", "_v1_"].concat() + &hex(64)),
            ("Shopify", ["shp", "at_"].concat() + &hex(32)),
            ("SendGrid", ["S", "G."].concat() + &mix(22) + "." + &mix(43)),
            ("Atlassian", ["ATA", "TT3"].concat() + &mix(180) + "=" + &hex(8)),
            ("Linear", ["lin", "_api_"].concat() + &mix(40)),
        ];
        for (whose, key) in &all {
            assert!(is_secret(key), "{whose}");
            // As it comes out of a page or a file.
            assert!(is_secret(&format!("  {key}\r\n")) && is_secret(&format!("\"{key}\"")), "{whose}, with something around it");
            // In a text it is a text, and half of one is nothing.
            assert!(!is_secret(&format!("The key is {key}")), "{whose}, in a sentence");
            assert!(!is_secret(&key[..12]), "{whose}, cut short");
        }
        // Every kind in the list is tried.
        for k in &KNOWN {
            assert!(all.iter().any(|(_, key)| k.fits(key)), "{:?}", k.starts);
        }
    }

    #[test]
    fn what_comes_close_is_kept() {
        let repeated = ["gh", "p_"].concat() + &"x".repeat(36);
        for text in [
            // A commit's hash, short and long, and a UUID.
            "d8fb11f", "d8fb11f0c2a94e7b6f3d5a1889e0b7c4d2f6a3e1", "3f2504e0-4f89-41d3-9a0c-0305e82c3301", "{3F2504E0-4F89-41D3-9A0C-0305E82C3301}",
            "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            // Of keys, but none.
            "Keys that begin with sk- are secret, those with pk_ are not.", "sk-", "sk-learn", "sk-learn-how-to-build-a-classifier-in-2024-with-an-example-part-2",
            "sk-proj-a-page-about-projects-in-2024-and-what-came-of-them-part-2", "sk-ant-farm-the-long-story-of-the-ants-in-the-garden-of-number-12-part-2",
            "ghp_your_token_here", &repeated, "xoxb-your-token-here", "glpat-", "sk_live_your_key_goes_here_and_not_there", "github_pat_",
            // Words in capitals, and a longer name that begins as AWS's do.
            "ASIAPACIFICCONFERENCE", "ASIAPACIFICMEETINGS", "AKIAQ7ZB2XWKQ7ZB2XWKQ7ZB", "AKIAq7zb2xwkq7zb2xwk",
            // Everyday things that look random.
            "https://example.com/a/0f3a9c71be0f3a9c71be?token=0f3a9c71be", "correct horse battery staple", "hunter2", "", "   ", "+49 30 1234567", "DE89 3704 0044 0532 0130 00",
            "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk", "ünïcödé ✓ 日本語",
        ] {
            assert!(!is_secret(text), "{text}");
        }
    }

    #[test]
    fn private_keys_are_told_by_their_bytes() {
        let dashes = "-".repeat(5);
        let of = |kind: &str, body: &str| format!("{dashes}BEGIN {kind}{dashes}\n{body}\n{dashes}END {kind}{dashes}\n");
        let (key, body) = ("PRIVATE KEY", mix(64) + "\n" + &mix(64) + "\n" + &mix(20) + "==");
        for kind in [key.to_string(), format!("RSA {key}"), format!("EC {key}"), format!("OPENSSH {key}"), format!("ENCRYPTED {key}"), format!("PGP {key} BLOCK")] {
            assert!(is_secret(&of(&kind, &body)), "{kind}");
        }
        // With Windows' line ends, in a longer file, in JSON, its end not copied, and one that is locked with a password.
        assert!(is_secret(&of(key, &body).replace('\n', "\r\n")));
        assert!(is_secret(&format!("# the server's\n{}\nport = 22", of(key, &body))));
        assert!(is_secret(&format!("{{\"private_key\": \"{}\"}}", of(key, &body).replace('\n', "\\n"))));
        assert!(is_secret(&format!("{dashes}BEGIN {key}{dashes}\n{body}")));
        assert!(is_secret(&of(&format!("RSA {key}"), &format!("Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,{}\n\n{body}", hex(32)))));
        // What may be seen, and texts about keys.
        assert!(!is_secret(&of("PUBLIC KEY", &body)) && !is_secret(&of("CERTIFICATE", &body)));
        assert!(!is_secret(&of(key, "...")));
        assert!(!is_secret(&format!("A file that begins with {dashes}BEGIN {key}{dashes} is a private one.")));
        assert!(!is_secret(&format!("{dashes}BEGIN ")) && !is_secret(&format!("{} {}", of(key, ""), body)));
    }
}
