//! The bindings cannot choose the codec of one encoding, as `tune` in call.js does. But
//! libWebRTC sends with the first codec in the description of the other side. So its order is
//! changed on this side only.

/// Moves `codec`, such as "AV1", to the front of the video line. Everything else stays.
pub fn prefer(sdp: &str, codec: &str) -> String {
    let first = numbers_of(sdp, codec);
    order(sdp, |numbers| {
        let (mut front, back): (Vec<_>, Vec<_>) =
            numbers.into_iter().partition(|number| first.contains(number));
        front.extend(back);
        front
    })
}

/// Gives the video line of `sdp` the order that it has in `like`.
pub fn order_like(sdp: &str, like: &str) -> String {
    let wanted: Vec<String> = video_numbers(like).unwrap_or_default();
    order(sdp, |mut numbers| {
        let place = |number: &String| wanted.iter().position(|it| it == number);
        numbers.sort_by_key(|number| place(number).unwrap_or(usize::MAX));
        numbers
    })
}

fn video_numbers(sdp: &str) -> Option<Vec<String>> {
    let line = sdp.lines().find(|line| line.starts_with("m=video "))?;
    Some(line.split(' ').skip(3).map(String::from).collect())
}

fn numbers_of(sdp: &str, codec: &str) -> Vec<String> {
    let video = sdp.find("m=video ").map_or("", |at| &sdp[at..]);
    let numbers = video.lines().filter_map(|line| {
        let (number, name) = line.strip_prefix("a=rtpmap:")?.split_once(' ')?;
        name.split('/').next()?.eq_ignore_ascii_case(codec).then(|| number.to_string())
    });
    numbers.collect()
}

fn order(sdp: &str, change: impl Fn(Vec<String>) -> Vec<String>) -> String {
    let line = |line: &str| {
        if !line.starts_with("m=video ") {
            return line.to_string();
        }
        let words: Vec<&str> = line.split(' ').collect();
        let numbers = change(words[3..].iter().map(|it| it.to_string()).collect());
        format!("{} {}", words[..3].join(" "), numbers.join(" "))
    };
    sdp.lines().map(line).map(|line| line + "\r\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDP: &str = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 97 45 46\r\na=rtpmap:96 VP8/90000\r\na=rtpmap:97 rtx/90000\r\na=rtpmap:45 AV1/90000\r\na=rtpmap:46 rtx/90000\r\n";

    #[test]
    fn the_wanted_codec_goes_to_the_front_and_back() {
        let changed = prefer(SDP, "av1");
        assert!(changed.contains("m=video 9 UDP/TLS/RTP/SAVPF 45 96 97 46\r\n"), "{changed}");
        assert_eq!(order_like(&changed, SDP), SDP);
    }

    #[test]
    fn an_unknown_codec_or_no_video_changes_nothing() {
        assert_eq!(prefer(SDP, "H267"), SDP);
        let voice = SDP.split("m=video").next().unwrap();
        assert_eq!(prefer(voice, "AV1"), voice);
    }
}
