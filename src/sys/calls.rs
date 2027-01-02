//! The video call of an appointment: its address, found in what the calendar says of it. Pure.

/// Where a video call is joined. Whoever has the address is in the call: it is never written anywhere, the log included.
#[derive(Clone, PartialEq)]
pub struct Call(String);

impl Call {
    pub fn address(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Call {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Call(..)")
    }
}

/// The first address in a text at which a video call is joined: https only, and only at the services known here.
pub fn find(text: &str) -> Option<Call> {
    // Descriptions may be HTML.
    let text = text.replace("&amp;", "&").replace("&nbsp;", " ").replace("&quot;", " ").replace("&lt;", " ").replace("&gt;", " ");
    let ends = |c: char| c.is_whitespace() || c.is_control() || "\"'<>[](){}|\\^`".contains(c);
    text.split(ends).filter_map(address).find(|a| joins(a)).map(|a| Call(a.to_string()))
}

/// The https address a word is or ends with ("Join:https://..."), without what ends the sentence. One inside another
/// address is that one's business.
fn address(word: &str) -> Option<&str> {
    let at = word.find("https://")?;
    let inside = word[..at].ends_with(|c: char| c.is_alphanumeric() || "/=?&%#".contains(c));
    let a = word[at..].trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_']);
    (!inside && a.len() <= 2000 && a.is_ascii()).then_some(a)
}

/// Whether a call is joined at this address, and not set up, dialled into or read about there.
fn joins(address: &str) -> bool {
    let rest = &address["https://".len()..];
    let (host, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    // A name, a password or a port before the path: not how any of them writes it, but how one is made to look like them.
    if !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return false;
    }
    let host = host.to_ascii_lowercase();
    let at = |of: &str| host == of || host.strip_suffix(of).is_some_and(|h| h.ends_with('.'));
    let path = path.to_ascii_lowercase();
    let path = path.split(['?', '#']).next().unwrap_or("");
    // Something has to come after it: which call.
    let under = |p: &str| path.strip_prefix(p).is_some_and(|x| !x.is_empty());
    if ["teams.microsoft.com", "teams.live.com", "teams.cloud.microsoft", "teams.microsoft.us"].into_iter().any(at) {
        under("/l/meetup-join/") || under("/meet/")
    } else if at("zoom.us") || at("zoomgov.com") {
        under("/j/") || under("/my/") || under("/w/")
    } else if host == "meet.google.com" {
        // "abc-defg-hij", or a name an organisation gave it.
        under("/lookup/") || path[path.len().min(1)..].split('-').map(str::len).eq([3, 4, 3])
    } else if at("webex.com") {
        under("/meet/") || under("/join/") || under("/wbxmjs/joinservice/") || path.ends_with("/j.php")
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Option<String> {
        find(text).map(|c| c.address().to_string())
    }

    #[test]
    fn a_call_is_found_where_it_is_joined() {
        for a in [
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting_Zm9v%40thread.v2/0?context=%7b%22Tid%22%3a%221%22%7d",
            "https://teams.microsoft.com/meet/2345678901234?p=AbCdEf",
            "https://teams.live.com/meet/9876543210",
            "https://us02web.zoom.us/j/81234567890?pwd=abcDEF.1",
            "https://zoom.us/my/studio",
            "https://meet.google.com/abc-defg-hij",
            "https://studio.webex.com/studio/j.php?MTID=m0123",
            "https://studio.webex.com/meet/ana",
        ] {
            assert_eq!(found(a).as_deref(), Some(a));
            assert_eq!(found(&format!("Agenda: https://docs.example/a. Join here:{a}. Bye")).as_deref(), Some(a), "in a sentence");
            assert_eq!(found(&format!("<p>Join <a href=\"{a}\">the call</a></p>")).as_deref(), Some(a), "in HTML");
            assert_eq!(found(&format!("Join\n<{a}>\n")).as_deref(), Some(a));
        }
        assert_eq!(found("https://zoom.us/j/1?a=1&amp;b=2&nbsp;or").as_deref(), Some("https://zoom.us/j/1?a=1&b=2"));
    }

    #[test]
    fn any_other_link_is_not_a_call() {
        for a in [
            "http://zoom.us/j/1",
            "zoom.us/j/1",
            "https://example.com/j/1",
            "https://notzoom.us/j/1",
            "https://zoom.us.example.com/j/1",
            "https://zoom.us@example.com/j/1",
            "https://ana:secret@zoom.us/j/1",
            "https://zoom.us:8443/j/1",
            "https://example.com/?to=https://zoom.us/j/1",
            "https://example.com/?to=https%3A%2F%2Fzoom.us%2Fj%2F1",
            "https://zoom.us\\@example.com/j/1",
            // What stands beside the link in an invitation.
            "https://us02web.zoom.us/u/kd1234",
            "https://zoom.us/j/",
            "https://teams.microsoft.com/meetingOptions/?organizerId=1",
            "https://aka.ms/JoinTeamsMeeting",
            "https://support.google.com/a/users/answer/9282720",
            "https://meet.google.com/",
            "https://meet.google.com/landing",
            "https://tel.meet/abc-defg-hij?pin=1",
            "https://studio.webex.com/studio/globalcallin.php?MTID=m0123",
            "https://help.webex.com/",
            "",
        ] {
            assert_eq!(found(a), None, "{a}");
        }
    }

    #[test]
    fn its_address_is_not_written_by_accident() {
        let c = find("https://meet.google.com/abc-defg-hij").unwrap();
        assert!(!format!("{c:?}").contains("google"));
    }
}
