//! The two messages that find out a public address (RFC 8489). str0m reads only those that are
//! signed, and a public server signs nothing.

use std::net::{IpAddr, SocketAddr};

const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
const QUESTION: [u8; 2] = [0, 1];
const ANSWER: [u8; 2] = [1, 1];
const XOR_MAPPED_ADDRESS: [u8; 2] = [0, 0x20];

/// The question. Its last 12 bytes are random, and the answer repeats them.
pub fn question() -> [u8; 20] {
    let mut message = [0; 20];
    message[..2].copy_from_slice(&QUESTION);
    message[4..8].copy_from_slice(&COOKIE);
    // Without randomness someone could guess it. An address that is wrong only fails.
    let _ = getrandom::fill(&mut message[8..]);
    message
}

pub fn read_answer(question: &[u8; 20], message: &[u8]) -> Option<SocketAddr> {
    let (head, mut rest) = message.split_first_chunk::<20>()?;
    if head[..2] != ANSWER || head[4..] != question[4..] {
        return None;
    }
    loop {
        let (kind, after) = rest.split_first_chunk::<2>()?;
        let (len, after) = after.split_first_chunk::<2>()?;
        let len = usize::from(u16::from_be_bytes(*len));
        let value = after.get(..len)?;
        if *kind == XOR_MAPPED_ADDRESS {
            return address(question, value);
        }
        rest = after.get(len.next_multiple_of(4)..)?;
    }
}

/// The address is mixed with the numbers of the question, so that no router changes it.
fn address(question: &[u8; 20], value: &[u8]) -> Option<SocketAddr> {
    let key = &question[4..];
    let ([_, family, a, b], ip) = value.split_first_chunk::<4>()?;
    let port = u16::from_be_bytes([a ^ key[0], b ^ key[1]]);
    let clear: Vec<u8> = ip.iter().zip(key).map(|(byte, key)| byte ^ key).collect();
    let ip = match family {
        1 => IpAddr::from(<[u8; 4]>::try_from(clear).ok()?),
        2 => IpAddr::from(<[u8; 16]>::try_from(clear).ok()?),
        _ => return None,
    };
    Some((ip, port).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples of RFC 5769.
    #[test]
    fn answers_of_the_standard_are_read() {
        let mut question = question();
        let id = [0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae];
        question[8..].copy_from_slice(&id);
        let head = [&ANSWER[..], &[0, 0], &COOKIE, &id].concat();
        let software = [&[0x80, 0x22, 0, 11][..], b"test vector "].concat();
        let four = [0, 0x20, 0, 8, 0, 1, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43];
        let six = [
            0, 0x20, 0, 20, 0, 2, 0xa1, 0x47, 0x01, 0x13, 0xa9, 0xfa, 0xa5, 0xd3, 0xf1, 0x79, 0xbc,
            0x25, 0xf4, 0xb5, 0xbe, 0xd2, 0xb9, 0xd9,
        ];
        let answer = |address: &[u8]| [&head[..], &software, address].concat();
        let read = |bytes: &[u8]| read_answer(&question, bytes);
        assert_eq!(read(&answer(&four)), Some("192.0.2.1:32853".parse().unwrap()));
        let long = "[2001:db8:1234:5678:11:2233:4455:6677]:32853".parse().unwrap();
        assert_eq!(read(&answer(&six)), Some(long));
        for len in 0..answer(&four).len() {
            assert_eq!(read(&answer(&four)[..len]), None);
        }
        let mut other = answer(&four);
        other[19] ^= 1;
        assert_eq!(read(&other), None, "an answer to another question");
    }
}
