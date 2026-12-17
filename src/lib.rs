// Copyright (c) 2022 DDN. All rights reserved.
// Use of this source code is governed by a MIT-style
// license that can be found in the LICENSE file.

mod structures;

use crate::structures::{Cardinality, Part, RangeOutput, flatten_ranges};
use combine::{
    Parser, attempt, between, choice, eof,
    error::Commit,
    error::{ParseError, StreamError},
    many1, not_followed_by, optional, parser,
    parser::{
        EasyParser,
        char::{alpha_num, digit, spaces},
        combinator::ignore,
        repeat::repeat_until,
        token::satisfy,
    },
    sep_by1,
    stream::{ResetStream, Stream, StreamErrorFor},
    token,
};
use itertools::Itertools as _;
use std::net::Ipv6Addr;

const CARDINALITY_THRESHOLD: u64 = 100_000;

fn comma<I>() -> impl Parser<I, Output = char>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    token(',')
}

fn open_bracket<I>() -> impl Parser<I, Output = char>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    token('[')
}

fn close_bracket<I>() -> impl Parser<I, Output = char>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    token(']')
}

fn dash<I>() -> impl Parser<I, Output = char>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    token('-')
}

fn optional_spaces<I>() -> impl Parser<I, Output = Option<()>>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    optional(spaces())
}

fn host_elements<I>() -> impl Parser<I, Output = String>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    many1(alpha_num().or(dash()).or(token('.')))
}

fn host_elements6<I>() -> impl Parser<I, Output = String>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    many1(satisfy(|c: char| c.is_ascii_hexdigit() || c == ':'))
}

/// Counts the colons ahead in the current hostlist, without consuming input.
/// Colons inside brackets don't count, and the scan stops at a top-level comma.
/// Every IPv6 address has at least two colons, while a plain hostname has none.
fn colons_ahead<I>(input: &mut I) -> Result<usize, I::Error>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    let checkpoint = input.checkpoint();
    let mut colons = 0;
    let mut in_bracket = false;

    while let Ok(c) = input.uncons() {
        match c {
            '[' => in_bracket = true,
            ']' => in_bracket = false,
            ',' if !in_bracket => break,
            ':' if !in_bracket => colons += 1,
            _ => {}
        }
    }

    input.reset(checkpoint)?;

    Ok(colons)
}

fn digits<I>() -> impl Parser<I, Output = String>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    many1(digit())
}

fn hex_digits<I>() -> impl Parser<I, Output = String>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    many1(satisfy(|c: char| c.is_ascii_hexdigit()))
}

fn leading_zeros<I>() -> impl Parser<I, Output = (usize, u64)>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    digits().and_then(|x| {
        let mut digits = x.chars().take_while(|x| x == &'0').count();

        if x.len() == digits {
            digits -= 1;
        }

        x.parse::<u64>()
            .map(|num| (digits, num))
            .map_err(StreamErrorFor::<I>::other)
    })
}

fn leading_hex<I>() -> impl Parser<I, Output = (usize, u64)>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    hex_digits().and_then(|x| {
        let mut digits = x.chars().take_while(|x| x == &'0').count();

        if x.len() == digits {
            digits -= 1;
        }

        u64::from_str_radix(&x, 16)
            .map(|num| (digits, num))
            .map_err(StreamErrorFor::<I>::other)
    })
}

fn range_digits<I>() -> impl Parser<I, Output = RangeOutput>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    attempt((
        leading_zeros(),
        optional_spaces().with(dash()),
        optional_spaces().with(leading_zeros()),
    ))
    .and_then(|((start_zeros, start), _, (end_zeros, end))| {
        let mut xs = [start, end];
        xs.sort_unstable();

        let same_prefix_len = start_zeros == end_zeros;

        let (range, start_zeros, end_zeros) = if start > end {
            (
                RangeOutput::RangeReversed(end_zeros, same_prefix_len, end, start),
                end_zeros,
                start_zeros,
            )
        } else {
            (
                RangeOutput::Range(start_zeros, same_prefix_len, start, end),
                start_zeros,
                end_zeros,
            )
        };

        if end_zeros > start_zeros {
            Err(StreamErrorFor::<I>::unexpected_static_message(
                "larger end padding",
            ))
        } else {
            Ok(range)
        }
    })
}

fn range_hex<I>() -> impl Parser<I, Output = RangeOutput>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    attempt((
        leading_hex(),
        optional_spaces().with(dash()),
        optional_spaces().with(leading_hex()),
    ))
    .and_then(|((start_zeros, start), _, (end_zeros, end))| {
        let same_prefix_len = start_zeros == end_zeros;

        let (range, start_zeros, end_zeros) = if start > end {
            (
                RangeOutput::HexRangeReversed(end_zeros, same_prefix_len, end, start),
                end_zeros,
                start_zeros,
            )
        } else {
            (
                RangeOutput::HexRange(start_zeros, same_prefix_len, start, end),
                start_zeros,
                end_zeros,
            )
        };

        if end_zeros > start_zeros {
            Err(StreamErrorFor::<I>::unexpected_static_message(
                "larger end padding",
            ))
        } else {
            Ok(range)
        }
    })
}

fn disjoint_digits<I>() -> impl Parser<I, Output = RangeOutput>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    let not_name = not_followed_by(
        optional_spaces()
            .with(digits())
            .skip(optional_spaces())
            .skip(dash())
            .map(|_| ""),
    );

    sep_by1(
        optional_spaces()
            .with(leading_zeros())
            .skip(optional_spaces()),
        attempt(comma().skip(not_name)),
    )
    .map(RangeOutput::Disjoint)
}

fn disjoint_hex<I>() -> impl Parser<I, Output = RangeOutput>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    let not_name = not_followed_by(
        optional_spaces()
            .with(hex_digits())
            .skip(optional_spaces())
            .skip(dash())
            .map(|_| ""),
    );

    sep_by1(
        optional_spaces()
            .with(leading_hex())
            .skip(optional_spaces()),
        attempt(comma().skip(not_name)),
    )
    .map(RangeOutput::HexDisjoint)
}

fn range<I>() -> impl Parser<I, Output = Vec<RangeOutput>>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    between(
        open_bracket(),
        close_bracket(),
        sep_by1(range_digits().or(disjoint_digits()), comma()),
    )
}

fn range6<I>() -> impl Parser<I, Output = Vec<RangeOutput>>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    between(
        open_bracket(),
        close_bracket(),
        sep_by1(range_hex().or(disjoint_hex()), comma()),
    )
}

fn hostlist4<I>() -> impl Parser<I, Output = Vec<Part>>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    repeat_until(
        choice([
            range().map(Part::Range).left(),
            optional_spaces()
                .with(host_elements())
                .map(Part::String)
                .right(),
        ]),
        attempt(optional_spaces().skip(ignore(comma()).or(eof()))),
    )
    .and_then(|xs: Vec<_>| {
        if xs.is_empty() {
            Err(StreamErrorFor::<I>::unexpected_static_message(
                "no host found",
            ))
        } else {
            Ok(xs)
        }
    })
}

fn hostlist6<I>() -> impl Parser<I, Output = Vec<Part>>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    repeat_until(
        choice([
            range6().map(Part::Range).left(),
            optional_spaces()
                .with(host_elements6())
                .map(Part::String)
                .right(),
        ]),
        attempt(optional_spaces().skip(ignore(comma()).or(eof()))),
    )
    .and_then(|xs: Vec<_>| {
        if xs.is_empty() {
            return Err(StreamErrorFor::<I>::unexpected_static_message(
                "no host found",
            ));
        }

        // Check the address shape with every range replaced by a single digit
        let shape: String = xs
            .iter()
            .map(|x| match x {
                Part::String(s) => s.as_str(),
                Part::Range(_) => "0",
            })
            .collect();

        if shape.parse::<Ipv6Addr>().is_err() {
            return Err(StreamErrorFor::<I>::unexpected_static_message(
                "invalid IPv6 address",
            ));
        }

        Ok(xs)
    })
}

fn hostlist<I>() -> impl Parser<I, Output = Vec<Part>>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    // Picked up front rather than by falling back from one to the other, so
    // a plain hostname is never read as hex and errors don't mix both syntaxes.
    parser(|input: &mut I| {
        let colons = colons_ahead(input).map_err(|e| Commit::Peek(e.into()))?;

        if colons >= 2 {
            hostlist6().parse_stream(input).into_result()
        } else {
            hostlist4().parse_stream(input).into_result()
        }
    })
}

fn hostlists<I>() -> impl Parser<I, Output = Vec<Vec<Part>>>
where
    I: Stream<Token = char>,
    I::Error: ParseError<I::Token, I::Range, I::Position>,
{
    sep_by1(hostlist(), optional_spaces().with(comma())).and_then(|xs: Vec<Vec<Part>>| {
        // Total over every hostlist, checked before anything is expanded
        let total = xs
            .iter()
            .fold(0u64, |acc, x| acc.saturating_add(x.cardinality()));

        if total > CARDINALITY_THRESHOLD {
            Err(StreamErrorFor::<I>::unexpected_static_message(
                "cardinality overflow",
            ))
        } else {
            Ok(xs)
        }
    })
}

pub fn parse(input: &str) -> Result<Vec<String>, combine::stream::easy::Errors<char, &str, usize>> {
    let (hosts, _) = hostlists()
        .easy_parse(input)
        .map_err(|err| err.map_position(|p| p.translate_position(input)))?;

    let mut xs = vec![];

    for parts in hosts {
        let x_prod: Vec<_> = parts
            .iter()
            .filter_map(Part::get_ranges)
            .map(|xs| flatten_ranges(xs))
            .multi_cartesian_product()
            .collect();

        // No ranges means no interpolation
        if x_prod.is_empty() {
            let mut s = String::new();

            for p in parts.clone() {
                if let Part::String(x) = p {
                    s.push_str(&x)
                }
            }

            xs.push(s);
        } else {
            for ys in x_prod {
                let mut it = ys.iter();

                let mut s = String::new();

                for p in parts.clone() {
                    match p {
                        Part::String(x) => s.push_str(&x),
                        Part::Range(_) => s.push_str(it.next().unwrap()),
                    }
                }

                xs.push(s);
            }
        }
    }

    Ok(xs.into_iter().unique().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use combine::parser::EasyParser;
    use insta::assert_debug_snapshot;

    #[test]
    fn test_leading_zeros() {
        assert_debug_snapshot!(leading_zeros().easy_parse("001"));
        assert_debug_snapshot!(leading_zeros().easy_parse("0001"));
        assert_debug_snapshot!(leading_zeros().easy_parse("01"));
        assert_debug_snapshot!(leading_zeros().easy_parse("00"));
        assert_debug_snapshot!(leading_zeros().easy_parse("0"));
        assert_debug_snapshot!(leading_zeros().easy_parse("042"));
        assert_debug_snapshot!(leading_zeros().easy_parse("042"));
    }

    #[test]
    fn test_range_digits() {
        assert_debug_snapshot!(range_digits().easy_parse("001-003"));
        assert_debug_snapshot!(range_digits().easy_parse("001 -  003"));
        assert_debug_snapshot!(range_digits().easy_parse("1-100"));
        assert_debug_snapshot!(range_digits().easy_parse("100-0"));
    }

    #[test]
    fn test_disjoint_digits() {
        assert_debug_snapshot!(disjoint_digits().easy_parse("1,2,3,4,5]"));
        assert_debug_snapshot!(disjoint_digits().easy_parse("1,2,3-5"));
        assert_debug_snapshot!(disjoint_digits().easy_parse("1,2,006,0007,3-5"));
    }

    #[test]
    fn test_range() {
        assert_debug_snapshot!(range().easy_parse("[1,2,3,4,5]"));
        assert_debug_snapshot!(range().easy_parse("[1,2,3-5]"));
        assert_debug_snapshot!(range().easy_parse("[1,2,3-5,6,7,8-10]"));
        assert_debug_snapshot!(range().easy_parse("[01-10]"));
    }

    #[test]
    fn test_hostlist() {
        assert_debug_snapshot!(hostlist4().easy_parse("oss1.local"));
        assert_debug_snapshot!(hostlist4().easy_parse("oss[1,2].local"));
        assert_debug_snapshot!(hostlist4().easy_parse(
            "hostname[2,6,7].iml.com,hostname[10,11-12,2-3,5].iml.com,hostname[15-17].iml.com"
        ));
    }

    #[test]
    fn test_hostlists() {
        assert_debug_snapshot!(hostlists().easy_parse("oss1.local"));
        assert_debug_snapshot!(hostlists().easy_parse("oss[1,2].local"));
        assert_debug_snapshot!(hostlists().easy_parse(
            "hostname[2,6,7].iml.com,hostname[10,11-12,2-3,5].iml.com,hostname[15-17].iml.com"
        ));
        assert_debug_snapshot!(hostlists().easy_parse(
            "hostname[2,6,7].iml.com, hostname[10,11-12,2-3,5].iml.com, hostname[15-17].iml.com"
        ));
    }

    #[test]
    fn test_parse() {
        assert_debug_snapshot!(parse("oss[1,2].local"));

        assert_debug_snapshot!(parse("oss1.local"));

        assert_debug_snapshot!(parse("hostname[10,11-12,002-003,5].iml.com"));

        assert_debug_snapshot!(parse(
            "hostname[2,6,7].iml.com,hostname[10,11-12,2-3,5].iml.com,hostname[15-17].iml.com"
        ));

        assert_debug_snapshot!(parse(
            "hostname[2,6,7].iml.com,  hostname[10,11-12,2-3,5].iml.com, hostname[15-17].iml.com"
        ));

        assert_debug_snapshot!("single item without ranges", parse("hostname1.iml.com"));

        assert_debug_snapshot!(
            "two items without ranges",
            parse("hostname1.iml.com, hostname2.iml.com")
        );

        assert_debug_snapshot!(
            "single item with single range",
            parse("hostname[6].iml.com")
        );

        assert_debug_snapshot!(
            "single item with single range and nothing after the range",
            parse("hostname[6]")
        );

        assert_debug_snapshot!(
            "single item with single digit prefixed range",
            parse("hostname[09-11]")
        );
        assert_debug_snapshot!(
            "single item with double digit prefixed range",
            parse("hostname[009-011]")
        );

        assert_debug_snapshot!("single item in reverse order", parse("hostname[7-5]"));

        assert_debug_snapshot!(
            "multiple items combined into regular and reverse order",
            parse("hostname[7-5], hostname[8,9], hostname[3,2,1]")
        );

        assert_debug_snapshot!("long range with prefix", parse("hostname[001-999]"));

        assert_debug_snapshot!(
            "single item with two ranges",
            parse("hostname[6,7]-[9-11].iml.com")
        );

        assert_debug_snapshot!(
            "single item with range containing mixture of comma and dash",
            parse("hostname[7,9-11].iml.com")
        );

        assert_debug_snapshot!(
            "Single range per hostname with dup",
            parse(
                "hostname[2,6,7].iml.com,hostname[10,11-12,2-4,5].iml.com, hostname[15-17].iml.com"
            )
        );

        assert_debug_snapshot!(
            "Multiple ranges per hostname in which the difference is 1",
            parse(
                "hostname[1,2-3].iml[2,3].com,hostname[3,4,5].iml[2,3].com,hostname[5-6,7].iml[2,3].com"
            )
        );

        assert_debug_snapshot!(
            "Multiple ranges per hostname in which the difference is 1 two formats",
            parse("hostname[1,2-3].iml[2,3].com,hostname[1,2,3].iml[2,4].com")
        );

        assert_debug_snapshot!(
            "Multiple ranges per hostname in which the difference is gt 1",
            parse("hostname[1,2-3].iml[2,3].com,hostname[4,5].iml[3,4].com")
        );

        assert_debug_snapshot!(
            "no prefix to prefix should throw an error",
            parse("hostname[9-0011]").unwrap_err()
        );

        assert_debug_snapshot!(
            "Overlapping ranges",
            parse("hostname[1,2-3].iml[2,3].com,hostname[3,4,5].iml[3,4].com")
        );

        assert_debug_snapshot!(
            "Duplicate without using a range",
            parse("hostname4.iml.com,hostname4.iml.com")
        );

        assert_debug_snapshot!(
            "Single item with single range and additional characters after range",
            parse("hostname[0-3]-eth0.iml.com")
        );

        assert_debug_snapshot!(
            "Single item with three ranges separated by character",
            parse("hostname[1,2]-[3-4]-[5,6].iml.com")
        );

        assert_debug_snapshot!(
            "Single item with two ranges and no separation between the ranges",
            parse("hostname[1,2][3,4].iml.com")
        );

        assert_debug_snapshot!(
            "Single item with prefix range starting at 0",
            parse("test[000-002].localdomain")
        );

        assert_debug_snapshot!(
            "Combined Ranges",
            parse(
                "hostname[2,6,7].iml.com,hostname[10,11-12,2-3,5].iml.com, hostname[15-17].iml.com"
            )
        );

        assert_debug_snapshot!(
            "Padding with a single and double digit number",
            parse("hostname[06-10]")
        );

        assert_debug_snapshot!(
            "Invalid character in range (snowman)",
            parse("test[00☃-002].localdomain")
        );

        assert_debug_snapshot!("Empty expression", parse(""));

        assert_debug_snapshot!(
            "No separation between comma's",
            parse("hostname[1,,2].iml.com")
        );

        assert_debug_snapshot!(
            "No separation between dashes",
            parse("hostname[1--2].iml.com")
        );

        assert_debug_snapshot!(
            "No separation between dash and comma",
            parse("hostname[1-,2].iml.com")
        );

        assert_debug_snapshot!(
            "No separation between comma and dash",
            parse("hostname[1,-2].iml.com")
        );

        assert_debug_snapshot!("Missing closing brace", parse("hostname[1"));

        assert_debug_snapshot!("Ending an expression with a comma", parse("hostname[1],"));

        assert_debug_snapshot!(
            "Beginning and ending prefixes don't match two single digit numbers",
            parse("hostname[01-009]")
        );

        assert_debug_snapshot!(
            "Having a closing brace before an opening brace",
            parse("hostname]00[asdf")
        );
    }

    #[test]
    fn test_parse_large_expression() {
        let xs = parse("atla-pio-03-o[048-051],atla-pio-05-o[052-055],atla-pio-07-o[056-059],atla-pio-09-o[060-063],atla-pio-11-o[064-067],atla-pio-13-o[068-071],atla-pip-03-o[072-075],atla-pip-05-o[076-079],atla-pip-07-o[080-083],atla-pip-11-o[088-091],atla-pip-13-o[092-095],atla-pip-09-o[085,087],atla-piq-03-o[096-099],atla-piq-05-o[100-103],atla-piq-07-o[104-107],atla-piq-09-o[108-111],atla-piq-11-o[112-115],atla-piq-13-o[116-119],atla-pir-03-o[120-123],atla-pir-05-o[124-127],atla-pir-07-o[128-131],atla-pir-09-o[132-135],atla-pir-11-o[136-139],atla-pir-13-o[140-143],atla-pis-03-m[000-003],atla-pis-05-o[000-003],atla-pis-07-o[004-007],atla-pis-09-o[008-011],atla-pis-11-o[012-015],atla-pis-13-o[016-019],atla-pis-15-o[020-023],atla-pit-03-m[004-007],atla-pit-05-o[024-027],atla-pit-07-o[028-031],atla-pit-09-o[032-035],atla-pit-11-o[036-039],atla-pit-15-o[044-047],atla-pit-13-o[040,042]").unwrap();

        assert_debug_snapshot!("Large expression", xs);
    }

    #[test]

    fn test_parse_osts() {
        assert_debug_snapshot!("Leading 0s", parse("OST01[00,01]"));
    }

    #[test]
    fn test_parse_ip_addresses() {
        assert_debug_snapshot!("IPv4 single", parse("192.168.0.1"));
        assert_debug_snapshot!("IPv6 compressed", parse("2001:db8::1"));
        assert_debug_snapshot!(
            "IPv6 full",
            parse("fe80:1234:5678:9abc:def0:1234:5678:9abc")
        );
        assert_debug_snapshot!("Multiple IPv6 literals", parse("2001:db8::1, 2001:db8::2"));
        assert_debug_snapshot!("IPv6 expansion", parse("2001:db8::[0-f]"));
        assert_debug_snapshot!("IPv6 expansion with base 16", parse("2001:db8::[00-10]"));
        assert_debug_snapshot!(
            "IPv6 expansion with multiple ranges",
            parse("2001:db[0-8]::[00-10]:1")
        );

        assert_debug_snapshot!("IPv4 with v6 range", parse("192.168.0.[0-f]").unwrap_err());
        assert_debug_snapshot!("IPv6 link-local compressed", parse("fe80::1"));
        assert_debug_snapshot!(
            "Mixed hostnames and IPv6",
            parse("oss[1-2], 2001:db8::[a-b]")
        );
    }

    #[test]
    fn test_parse_picks_parser_up_front() {
        // A single colon is not IPv6, so decimal ranges must not be read as hex
        assert!(parse("node[8-12]:22").is_err());
        assert!(parse("x[08-10]:y").is_err());

        // Not IPv6 addresses
        for input in [
            ":::",
            "-:-",
            "foo:bar",
            "foo:bar:baz",
            "1::2::3",
            "2001:db8::[0-f]::1",
        ] {
            assert!(parse(input).is_err(), "{input}");
        }

        // Errors for plain hostnames must not mention IPv6 syntax
        let err = parse("hostname]00[asdf").unwrap_err().to_string();
        assert!(!err.contains("':'"), "{err}");
    }

    #[test]
    fn test_parse_capacity() {
        assert_eq!(parse("2001:db8::[0000-ffff]").unwrap().len(), 65_536);
        assert_eq!(parse("x[1-100000]").unwrap().len(), 100_000);
        assert_eq!(parse("x[0-99998,99999]").unwrap().len(), 100_000);

        for input in [
            // IPv6
            "2001:db8::[0-f]:[0000-ffff]",
            // IPv4
            "10.[0-1].[0-255].[0-255]",
            // Off by one at the limit
            "x[1-100001]",
            // A single element range must not zero the product
            "x[0-4294967295][5-5]",
            // Items in one bracket add up
            "x[0-99999,100000]",
            // The limit covers all hostlists together
            "a[0-59999],b[0-59999]",
            // Overflow saturates instead of wrapping
            "x[0-18446744073709551615][0-18446744073709551615]",
        ] {
            let err = parse(input).unwrap_err().to_string();

            assert!(err.contains("cardinality overflow"), "{input}: {err}");
        }
    }
}
