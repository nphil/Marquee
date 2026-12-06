use super::*;
use crate::pairmux::tests::{fragmented, Spec};

/// Two in-memory files standing in for the relay.
struct Files(Vec<(String, Vec<u8>)>);

impl Upstream for Files {
    fn read_exact(&mut self, url: &str, at: u64, dst: &mut [u8]) -> io::Result<()> {
        let file = &self.0.iter().find(|(u, _)| u == url).ok_or_else(|| other("no such file"))?.1;
        let from = at as usize;
        let src = file.get(from..from + dst.len()).ok_or(io::ErrorKind::UnexpectedEof)?;
        dst.copy_from_slice(src);
        Ok(())
    }
}

fn files() -> Files {
    let v = Spec::new(1, 24000, 0xAA, &[(120_000, 900), (120_000, 800), (120_000, 700)]);
    let a = Spec::new(1, 44100, 0xBB, &[(441_000, 300), (441_000, 200)]);
    Files(vec![("v".into(), fragmented(&v)), ("a".into(), fragmented(&a))])
}

fn ask(server: &PairServer, path: &str, range: Option<&str>) -> (String, Vec<u8>) {
    let mut c = TcpStream::connect(server.addr).unwrap();
    let range = range.map(|r| format!("Range: bytes={r}\r\n")).unwrap_or_default();
    c.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n{range}\r\n").as_bytes()).unwrap();
    let mut all = vec![];
    c.read_to_end(&mut all).unwrap();
    let split = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    (String::from_utf8(all[..split].to_vec()).unwrap(), all[split..].to_vec())
}

fn path(url: &str) -> String {
    url.strip_prefix("http://127.0.0.1:").unwrap().split_once('/').map(|(_, p)| format!("/{p}")).unwrap()
}

#[test]
fn the_pair_is_served_as_one_file_and_any_range_of_it_is_that_file_cut() {
    let server = PairServer::start_with(Arc::new(|| Box::new(files()) as Box<dyn Upstream>)).unwrap();
    let url = server.register("v", "a");
    assert!(is_pair_url(&url));
    let (head, whole) = ask(&server, &path(&url), None);
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    assert!(head.contains(&format!("Content-Length: {}", whole.len())));
    let mut up = files();
    let (v, a) = (read_head(&mut up, "v").unwrap(), read_head(&mut up, "a").unwrap());
    let layout = pairmux::weave(&v, &a).unwrap();
    assert_eq!(whole.len() as u64, layout.len());
    assert_eq!(&whole[..layout.header().len()], layout.header());
    // every audio fragment arrives renumbered, every video one as it was
    for p in layout.pieces() {
        let got = &whole[p.at as usize..][..p.len as usize];
        let mut want = vec![0; p.len as usize];
        up.read_exact(if p.track == Track::Video { "v" } else { "a" }, p.src, &mut want).unwrap();
        if p.track == Track::Audio {
            pairmux::retrack(&mut want, layout.audio_track()).unwrap();
        }
        assert_eq!(got, &want[..]);
    }
    // a range starting inside a fragment, and one reaching the end
    let from = layout.pieces()[2].at + 5;
    let (head, part) = ask(&server, &path(&url), Some(&format!("{from}-")));
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    assert!(head.contains(&format!("Content-Range: bytes {from}-{}/{}", layout.len() - 1, layout.len())), "{head}");
    assert_eq!(part, whole[from as usize..]);
    let (_, span) = ask(&server, &path(&url), Some("3-40"));
    assert_eq!(span, whole[3..=40]);
}

#[test]
fn a_range_past_the_end_an_unknown_address_and_an_unweavable_pair_are_refused() {
    let server = PairServer::start_with(Arc::new(|| Box::new(files()) as Box<dyn Upstream>)).unwrap();
    let url = server.register("v", "a");
    let (head, _) = ask(&server, &path(&url), Some("999999999-"));
    assert!(head.starts_with("HTTP/1.1 416") && head.contains("Content-Range: bytes */"), "{head}");
    let (head, _) = ask(&server, "/0000000000000000.mp4", None);
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let (head, _) = ask(&server, &path(&server.register("v", "v-is-not-audio-and-missing")), None);
    assert!(head.starts_with("HTTP/1.1 502"), "{head}");
}

#[test]
fn registering_a_pair_twice_gives_one_address_and_the_oldest_pair_is_dropped_past_the_cap() {
    let server = PairServer::start_with(Arc::new(|| Box::new(files()) as Box<dyn Upstream>)).unwrap();
    let first = server.register("v", "a");
    assert_eq!(server.register("v", "a"), first);
    for i in 0..ENTRIES_MAX {
        server.register(&format!("v{i}"), "a");
    }
    let (head, _) = ask(&server, &path(&first), None);
    assert!(head.starts_with("HTTP/1.1 404"), "the first pair was pushed out");
}

#[test]
fn only_this_servers_own_addresses_are_pair_addresses() {
    assert!(is_pair_url("http://127.0.0.1:40123/00ff00ff00ff00ff.mp4"));
    for not in [
        "https://yattee.example/proxy/relay?url=x",
        "http://127.0.0.1:40123/00ff.mp4",
        "http://127.0.0.1:/00ff00ff00ff00ff.mp4",
        "http://192.168.1.2:40123/00ff00ff00ff00ff.mp4",
        "http://127.0.0.1:40123/00ff00ff00ff00ff.mp4?x",
    ] {
        assert!(!is_pair_url(not), "{not}");
    }
}
