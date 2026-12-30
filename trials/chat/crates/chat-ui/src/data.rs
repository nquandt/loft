//! Generated messages. No network, no storage.
use gpui::SharedString;
use std::ops::Range;

pub const COUNT: usize = 10_000;

pub struct Message {
    pub author: &'static str,
    pub time: SharedString,
    pub body: SharedString,
    pub links: Vec<Range<usize>>,
}

impl Message {
    pub fn new(author: &'static str, time: String, body: String) -> Self {
        let links = find_links(&body);
        Self { author, time: time.into(), body: body.into(), links }
    }
}

const PEOPLE: &[&str] = &["Jonah", "Ines", "Alex", "Sam", "Kim", "Robin", "Priya", "Mara", "Theo"];

const LINES: &[&str] = &[
    "ok",
    "Ten minutes.",
    "The proof is you, falling. 😂",
    "👍🏽",
    "👩‍👩‍👧‍👦 family trip? 🏕️ 🇯🇵",
    "Found the recording from Sunday. Nobody touched the rope, I have proof.",
    "We are in the Lounge if anyone wants to try the tower again. I will stream it.",
    "Kim will want to see this one in the morning.",
    "明日の夜、もう一回登りませんか？今度はロープを忘れないでね。",
    "録画を見ました。最後のジャンプ、すごかったです！🎉",
    "我看了录像，最后一跳太厉害了。明天晚上八点再来一次？",
    "谁有新的地图链接？ https://example.com/maps/塔 谢谢！",
    "شاهدت التسجيل، القفزة الأخيرة كانت رائعة! هل نلعب غدا؟",
    "الرابط هنا https://example.com/ar والموعد الساعة 8",
    "Notes are at https://example.com/notes/tower-run?week=42 and the build is on https://example.org/builds.",
    "Can someone check https://example.com/a/very/long/path/that/keeps/going/and/going/until/it/has/to/wrap/on/a/phone?ref=chat please",
    "Naïve café façade, żółć, Привет, Ελληνικά: accents are fine too.",
    "Plan for tonight:\n1. warm up on the short wall\n2. two clean runs of the tower\n3. record the third one",
    "I think the problem is the wind on the last platform. It pushes you left just as the camera turns, so everyone jumps early and lands on the edge. If we wait for the second gust there is a gap of about a second, which is plenty once you know it is there. I tried it six times and made it five.",
    "Same.",
    "Who is bringing snacks? 🍕🍜🧋",
];

pub fn generate(count: usize) -> Vec<Message> {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as usize % n
    };
    let mut messages: Vec<Message> = (0..count)
        .map(|i| {
            let mut body = LINES[next(LINES.len())].to_string();
            if next(6) == 0 {
                body.push(if next(2) == 0 { '\n' } else { ' ' });
                body.push_str(LINES[next(LINES.len())]);
            }
            let minute = i * 1260 / count.max(1);
            let time = format!("{:02}:{:02}", minute / 60, minute % 60);
            Message::new(PEOPLE[next(PEOPLE.len())], time, body)
        })
        .collect();
    // A known end, so that every start shows the scripts and links on screen.
    for (author, time, body) in [
        (
            "Jonah",
            "21:04",
            "Found the recording from Sunday. Nobody touched the rope, I have proof.",
        ),
        ("Ines", "21:06", "The proof is you, falling. 😂 https://example.com/clips/14"),
        ("Priya", "21:07", "録画を見ました。最後のジャンプ、すごかったです！🎉"),
        ("Theo", "21:08", "我看了录像，明天晚上八点再来一次？ 👩‍👩‍👧‍👦"),
        ("Mara", "21:09", "شاهدت التسجيل، القفزة الأخيرة كانت رائعة!"),
        (
            "Alex",
            "21:11",
            "We are in the Lounge if anyone wants to try the tower again. I will stream it.",
        ),
        ("Sam", "21:12", "Ten minutes. Kim will want to see this one in the morning."),
    ] {
        messages.push(Message::new(author, time.into(), body.into()));
    }
    messages.drain(..messages.len() - count);
    messages
}

fn find_links(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find("https://").or_else(|| text[from..].find("http://")) {
        let start = from + at;
        let rest = &text[start..];
        let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let len = rest[..len].trim_end_matches(['.', ',', '!', ')', ';']).len();
        out.push(start..start + len);
        from = start + len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_end_before_punctuation() {
        let text = "at https://a.b/c?d=1 and https://e.f.";
        let found: Vec<_> = find_links(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, ["https://a.b/c?d=1", "https://e.f"]);
    }

    #[test]
    fn exact_count() {
        assert_eq!(generate(COUNT).len(), COUNT);
    }
}
