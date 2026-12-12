// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access over TCP (design/mcp-design.md §2 "Transports"): MCP's Streamable HTTP
   transport on a per-vault loopback port, next to the Unix socket. Built on std::net and
   threads like the socket server, with a small strict HTTP/1.1 reader: no new crates.

   The pieces here are pure or socket-local so they can be tested alone; server.rs runs
   the listener and the sessions:
   - read_request: one request with bounded header bytes / header count / body, a
     deadline for the whole head (slow senders are cut), Content-Length bodies only
   - Gate::check: Host must name the bound address (or an allowed name), an Origin
     header is refused unless allowed, the bearer token is compared in constant time
   - Budget: native connection questions per vault, at most one open and a few a minute
   - Slots: connections per vault
   - response: no CORS headers, ever */

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::cfg::Secret;
    use std::io::{BufReader, Write};
    use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    const TOK: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn parse(raw: &[u8], body_max: usize) -> Result<Option<Request>, u16> {
        read_request(&mut BufReader::new(raw), &LIMITS, body_max)
    }

    fn req(head: &str) -> Request {
        parse(format!("{head}\r\n\r\n").as_bytes(), LIMITS.body).unwrap().unwrap()
    }

    fn gate() -> Gate {
        Gate { bind: IpAddr::V4(Ipv4Addr::LOCALHOST), port: 47210, hosts: vec![], origins: vec![], token: Secret::new(TOK.into()) }
    }

    #[test]
    fn http_reads_a_request_with_a_body() {
        let r = parse(b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:47210\r\nContent-Length: 4\r\ncontent-type: application/json\r\n\r\n{}\r\nXX", LIMITS.body)
            .unwrap()
            .unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/mcp"));
        assert_eq!(r.header("content-length"), Some("4"));
        assert_eq!(r.header("Content-Type"), Some("application/json"), "names are case-insensitive");
        assert_eq!(r.body, b"{}\r\n");
        // a clean EOF before any byte is no request, not an error
        assert_eq!(parse(b"", LIMITS.body), Ok(None));
    }

    #[test]
    fn http_bounds_the_head_and_the_body() {
        // too many header bytes, too many headers: 431
        let big = format!("GET /mcp HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(LIMITS.header_bytes));
        assert_eq!(parse(big.as_bytes(), LIMITS.body).err(), Some(431));
        let many: String = (0..=LIMITS.headers).map(|i| format!("X{i}: y\r\n")).collect();
        assert_eq!(parse(format!("GET /mcp HTTP/1.1\r\n{many}\r\n").as_bytes(), LIMITS.body).err(), Some(431));
        // a body over the limit is refused before it is read: 413
        let over = format!("POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n\r\n", LIMITS.body_init + 1);
        assert_eq!(parse(over.as_bytes(), LIMITS.body_init).err(), Some(413));
        // chunked bodies are not taken: 501; a POST without a length: 411
        assert_eq!(parse(b"POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n", LIMITS.body).err(), Some(501));
        assert_eq!(parse(b"POST /mcp HTTP/1.1\r\n\r\n", LIMITS.body).err(), Some(411));
        // malformed: bad request line, two lengths, a bad length, two Host headers, a line fold, HTTP/1.0
        for bad in [
            &b"POST\r\n\r\n"[..],
            b"POST /mcp HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
            b"POST /mcp HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
            b"POST /mcp HTTP/1.1\r\nContent-Length: +1\r\n\r\nx",
            b"GET /mcp HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",
            b"GET /mcp HTTP/1.1\r\nX: a\r\n b\r\n\r\n",
            b"GET /mcp HTTP/1.0\r\n\r\n",
        ] {
            assert_eq!(parse(bad, LIMITS.body).err(), Some(400), "{}", String::from_utf8_lossy(bad));
        }
        // a body cut short is an error, not a short request
        assert!(parse(b"POST /mcp HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc", LIMITS.body).is_err());
    }

    #[test]
    fn http_cuts_a_slow_head_at_its_deadline() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        let t = std::thread::spawn(move || {
            // one byte every 50 ms: each read is quick, the head never ends
            for b in b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Slow: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".iter() {
                if c.write_all(&[*b]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let t0 = Instant::now();
        let r = read_request(&mut BufReader::new(Timed::new(s, Duration::from_millis(400))), &LIMITS, LIMITS.body);
        assert_eq!(r.err(), Some(408));
        assert!(t0.elapsed() < Duration::from_secs(2), "cut at the deadline, not after the last byte ({:?})", t0.elapsed());
        let _ = t.join();
        assert!(LIMITS.head_time <= Duration::from_secs(10) && LIMITS.body_time <= Duration::from_secs(30));
        assert!(LIMITS.idle_time <= Duration::from_secs(120));
    }

    #[test]
    fn http_gate_wants_the_bound_host() {
        let g = gate();
        let auth = format!("Authorization: Bearer {TOK}");
        for ok in ["127.0.0.1:47210", "localhost:47210"] {
            assert_eq!(g.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: {ok}\r\n{auth}"))), Ok(()), "{ok}");
        }
        // DNS rebinding: a name the user did not allow, another port, no Host at all
        for bad in ["Host: evil.example:47210", "Host: 127.0.0.1:47211", "Host: 127.0.0.1", "Host: 127.0.0.1:47210.evil", ""] {
            let r = req(&format!("POST /mcp HTTP/1.1\r\n{bad}{}{auth}", if bad.is_empty() { "" } else { "\r\n" }));
            assert_eq!(g.check(&r), Err(403), "{bad:?}");
        }
        // a name the user allowed (e.g. a tailnet name in front of tailscale serve)
        let g2 = Gate { hosts: vec!["box.tail1234.ts.net".into()], ..gate() };
        assert_eq!(g2.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: box.tail1234.ts.net\r\n{auth}"))), Ok(()));
        assert_eq!(g2.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: BOX.tail1234.ts.net:47210\r\n{auth}"))), Ok(()));
        // the IPv6 loopback when bound there
        let g6 = Gate { bind: "::1".parse().unwrap(), ..gate() };
        assert_eq!(g6.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: [::1]:47210\r\n{auth}"))), Ok(()));
        // a network bind: its own address, not the loopback names
        let gn = Gate { bind: "100.64.1.2".parse().unwrap(), ..gate() };
        assert_eq!(gn.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: 100.64.1.2:47210\r\n{auth}"))), Ok(()));
        assert_eq!(gn.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: localhost:47210\r\n{auth}"))), Err(403));
    }

    #[test]
    fn http_gate_refuses_an_origin_unless_allowed() {
        let g = gate();
        let base = format!("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:47210\r\nAuthorization: Bearer {TOK}");
        for o in ["https://evil.example", "null", "http://127.0.0.1:47210", ""] {
            assert_eq!(g.check(&req(&format!("{base}\r\nOrigin: {o}"))), Err(403), "Origin {o:?}");
        }
        let g2 = Gate { origins: vec!["https://harness.example".into()], ..gate() };
        assert_eq!(g2.check(&req(&format!("{base}\r\nOrigin: https://harness.example"))), Ok(()));
        assert_eq!(g2.check(&req(&format!("{base}\r\nOrigin: https://harness.example.evil"))), Err(403));
    }

    #[test]
    fn http_gate_wants_the_token_on_every_request() {
        let g = gate();
        let h = "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:47210";
        assert_eq!(g.check(&req(h)), Err(401), "no token");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: Bearer {}", "f".repeat(64)))), Err(401), "wrong token");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: Bearer {}", &TOK[..63]))), Err(401), "a prefix");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: Bearer {TOK}0"))), Err(401), "longer");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: Basic {TOK}"))), Err(401), "another scheme");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: bearer {TOK}"))), Ok(()), "the scheme is case-insensitive");
        // a token in the URL is not a token
        let q = req(&format!("POST /mcp?token={TOK} HTTP/1.1\r\nHost: 127.0.0.1:47210"));
        assert_eq!(g.check(&q), Err(401));
        // an empty stored token opens nothing
        let none = Gate { token: Secret::default(), ..gate() };
        assert_eq!(none.check(&req(&format!("{h}\r\nAuthorization: Bearer "))), Err(401));
        assert_eq!(none.check(&req(h)), Err(401));
        // the Host and Origin checks come first: no answer tells a page whether a token was right
        assert_eq!(g.check(&req(&format!("{h}\r\nOrigin: https://evil.example"))), Err(403));
    }

    #[test]
    fn http_ct_eq_compares_whole_values() {
        assert!(ct_eq(TOK.as_bytes(), TOK.as_bytes()));
        assert!(!ct_eq(TOK.as_bytes(), &TOK.as_bytes()[..63]));
        assert!(!ct_eq(b"", TOK.as_bytes()));
        assert!(ct_eq(b"", b""));
        let mut last = TOK.as_bytes().to_vec();
        last[63] ^= 1;
        assert!(!ct_eq(TOK.as_bytes(), &last));
        let mut first = TOK.as_bytes().to_vec();
        first[0] ^= 1;
        assert!(!ct_eq(TOK.as_bytes(), &first));
    }

    #[test]
    fn http_answers_carry_no_cors_and_say_how_to_authenticate() {
        let r = String::from_utf8(response(401, &[], b"")).unwrap();
        assert!(r.starts_with("HTTP/1.1 401 "), "{r}");
        assert!(r.contains("\r\nWWW-Authenticate: Bearer"), "{r}");
        let ok = String::from_utf8(response(200, &[("Content-Type", "application/json"), ("Mcp-Session-Id", "s")], b"{}")).unwrap();
        assert!(ok.contains("\r\nContent-Length: 2\r\n") && ok.ends_with("\r\n\r\n{}"), "{ok}");
        for r in [&r, &ok] {
            assert!(!r.to_ascii_lowercase().contains("access-control-"), "{r}");
        }
        // a header value can not split the answer
        let inj = String::from_utf8(response(200, &[("Mcp-Session-Id", "a\r\nSet-Cookie: x")], b"")).unwrap();
        assert!(!inj.contains("\r\nSet-Cookie"), "{inj}");
    }

    #[test]
    fn http_consent_budget_is_one_open_and_a_few_a_minute() {
        let t0 = Instant::now();
        let mut b = Budget::new(LIMITS.consent_per_min, 1);
        assert!(b.take(t0));
        assert!(!b.take(t0), "one question open at a time");
        b.release();
        for i in 1..LIMITS.consent_per_min {
            assert!(b.take(t0 + Duration::from_secs(i as u64)), "{i}");
            b.release();
        }
        assert!(!b.take(t0 + Duration::from_secs(30)), "the minute's budget is spent");
        assert!(b.take(t0 + Duration::from_secs(61)), "a minute later there is room again");
        assert!(LIMITS.consent_per_min <= 10);
    }

    #[test]
    fn http_connection_slots_are_bounded_and_given_back() {
        let s = Slots::new(2);
        let a = s.take().unwrap();
        let _b = s.take().unwrap();
        assert!(s.take().is_none(), "the third connection gets no slot");
        drop(a);
        assert!(s.take().is_some(), "a closed connection frees its slot");
        assert!(LIMITS.conns >= 2 && LIMITS.conns <= 64);
    }

    #[test]
    fn http_session_ids_come_from_the_os_rng() {
        let (a, b) = (session_id().unwrap(), session_id().unwrap());
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()), "{a}");
        assert_ne!(a, b);
    }
}
