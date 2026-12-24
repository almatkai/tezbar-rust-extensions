//! Private Subnet Generator: random private prefixes that stay clear of common defaults.
use crate::{history, shared::{self, ACT, RUN}};
use serde_json::{json, Value};
use std::net::{Ipv4Addr, Ipv6Addr};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const ALL: &str = "all";

/// An address range. IPv4 addresses use the lowest 32 bits.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Prefix {
    address: u128,
    length: u32,
}

const fn v4(a: u8, b: u8, c: u8, length: u32) -> Prefix {
    Prefix { address: u32::from_be_bytes([a, b, c, 0]) as u128, length }
}

const fn v6(a: u16, b: u16, c: u16, length: u32) -> Prefix {
    Prefix { address: (a as u128) << 112 | (b as u128) << 96 | (c as u128) << 80, length }
}

struct Family {
    name: &'static str,
    bits: u32,
    default_length: u32,
    history: &'static str,
    /// RFC 1918 and RFC 4193. No IANA special-purpose range lies inside them.
    pools: &'static [Prefix],
    /// Ranges that routers, containers and clusters use by default.
    avoid: &'static [Prefix],
}

static IPV4: Family = Family {
    name: "IPv4",
    bits: 32,
    default_length: 24,
    history: "history-ipv4",
    pools: &[v4(10, 0, 0, 8), v4(172, 16, 0, 12), v4(192, 168, 0, 16)],
    avoid: &[
        v4(10, 0, 0, 24),      // Xfinity gateways
        v4(10, 0, 1, 24),      // Apple AirPort
        v4(10, 42, 0, 16),     // k3s pods
        v4(10, 43, 0, 16),     // k3s services
        v4(10, 88, 0, 16),     // Podman
        v4(10, 96, 0, 12),     // Kubernetes services
        v4(10, 244, 0, 16),    // Flannel pods
        v4(10, 254, 0, 16),    // router loopbacks
        v4(10, 255, 0, 16),    // router loopbacks
        v4(172, 17, 0, 16),    // Docker bridge
        v4(192, 168, 0, 24),   // home routers
        v4(192, 168, 1, 24),   // home routers
        v4(192, 168, 2, 24),   // Speedport, Belkin
        v4(192, 168, 100, 24), // cable modems
        v4(192, 168, 178, 24), // FRITZ!Box
    ],
};

static IPV6: Family = Family {
    name: "IPv6",
    bits: 128,
    default_length: 48,
    history: "history-ipv6",
    pools: &[v6(0xfd00, 0, 0, 8)],
    avoid: &[
        v6(0xfd00, 0, 0, 48),           // Global ID of zeros
        v6(0xfd00, 0x0ec2, 0, 32),      // AWS services
        v6(0xfdff, 0xffff, 0xffff, 48), // Global ID of ones
    ],
};

impl Family {
    fn text(&self, prefix: Prefix) -> String {
        let length = prefix.length;
        match u32::try_from(prefix.address) {
            Ok(address) if self.bits == 32 => format!("{}/{length}", Ipv4Addr::from(address)),
            _ => format!("{}/{length}", Ipv6Addr::from(prefix.address)),
        }
    }

    fn names(&self, pools: &[Prefix]) -> String {
        pools.iter().map(|pool| self.text(*pool)).collect::<Vec<_>>().join(", ")
    }

    /// The numbers, first and last, of the subnets of `length` that `prefix` touches.
    fn subnets(&self, prefix: Prefix, length: u32) -> (u128, u128) {
        let number = |address: u128| address.checked_shr(self.bits - length).unwrap_or(0);
        let rest = u128::MAX.checked_shr(128 - self.bits + prefix.length).unwrap_or(0);
        (number(prefix.address), number(prefix.address | rest))
    }

    /// Runs of free subnets inside a pool.
    fn free(&self, pool: Prefix, length: u32) -> Vec<(u128, u128)> {
        let (mut next, last) = self.subnets(pool, length);
        let mut taken: Vec<_> = self.avoid.iter().map(|range| self.subnets(*range, length)).filter(|(from, to)| *to >= next && *from <= last).collect();
        taken.sort_unstable();
        let mut free = Vec::new();
        for (from, to) in taken {
            if from > next {
                free.push((next, from - 1));
            }
            next = next.max(to + 1);
        }
        if next <= last {
            free.push((next, last));
        }
        free
    }

    /// A random subnet; every free one is equally likely.
    fn random(&self, pools: &[Prefix], length: u32) -> Result<String, String> {
        if length > self.bits {
            return Err(format!("/{length} is not a prefix length for {}. The longest is /{}.", self.name, self.bits));
        }
        let fitting: Vec<Prefix> = pools.iter().copied().filter(|pool| pool.length <= length).collect();
        if fitting.is_empty() {
            return Err(format!("A /{length} does not fit into {}", self.names(pools)));
        }
        let free: Vec<_> = fitting.iter().flat_map(|pool| self.free(*pool, length)).collect();
        let total = free.iter().map(|(from, to)| to - from + 1).sum();
        if total == 0 {
            return Err(format!("Every /{length} in {} overlaps a common default range", self.names(&fitting)));
        }
        let mut place = shared::below(total)?;
        for (from, to) in free {
            let size = to - from + 1;
            if place < size {
                let address = (from + place) << (self.bits - length);
                return Ok(self.text(Prefix { address, length }));
            }
            place -= size;
        }
        Err("No subnet was found".into())
    }
}

/// "20" and "/20"; an empty argument means the usual length.
fn length(family: &Family, payload: &Value) -> Result<u32, String> {
    let text = ui::text(&payload["argumentValues"], "length").trim();
    if text.is_empty() {
        return Ok(family.default_length);
    }
    let digits = text.strip_prefix('/').unwrap_or(text);
    let number = digits.parse().ok().filter(|_| digits.len() <= 3 && digits.bytes().all(|b| b.is_ascii_digit()));
    number.ok_or_else(|| "The prefix length must be a number such as 20 or /20".into())
}

fn generate(family: &Family, payload: &Value, state: &mut Value) {
    let pool = family.pools.iter().find(|pool| family.text(**pool) == ui::text(state, "pool"));
    let pools = pool.map_or(family.pools, std::slice::from_ref);
    let made = length(family, payload).and_then(|length| family.random(pools, length));
    state["current"] = json!(made.as_ref().ok());
    state["problem"] = json!(made.err());
}

fn draw(family: &Family, state: &mut Value, earlier: Vec<String>) -> Value {
    let mut view = View::default();
    let again = view.action("Generate New Prefix", "new", Value::Null);
    let newest = match state["current"].as_str() {
        Some(prefix) => {
            let copy = view.action("Copy to Clipboard", "copy", prefix);
            ui::list_item("new", prefix, "", None, vec![copy, again.clone()])
        }
        None => ui::list_item("new", ui::text(state, "problem"), "", None, vec![again.clone()]),
    };
    let mut children = vec![ui::section("New prefix", vec![newest])];
    if !earlier.is_empty() {
        let rows = earlier.iter().map(|prefix| {
            let mut actions = vec![view.action("Copy to Clipboard", "copy", prefix.as_str()), again.clone()];
            actions.extend(history::actions(&mut view, prefix));
            ui::list_item(prefix, prefix, "", None, actions)
        });
        children.push(history::section(rows.collect()));
    }
    let mut props = json!({"searchBarPlaceholder": "Search prefixes"});
    if family.pools.len() > 1 {
        let names: Vec<String> = family.pools.iter().map(|pool| family.text(*pool)).collect();
        let options = std::iter::once((ALL, "All private ranges")).chain(names.iter().map(|name| (name.as_str(), name.as_str())));
        props["searchBarAccessory"] = view.dropdown("Private range", ui::text(state, "pool"), "pool", options);
    }
    let title = format!("Generate Private {} Prefix", family.name);
    view.finish(state, &title, ui::node("List", props, children))
}

/// Makes a prefix, saves it and shows it above the earlier ones.
async fn renew(ctx: &ExtensionContext, family: &'static Family, payload: &Value, state: &mut Value) -> CoreResult {
    generate(family, payload, state);
    let size = history::size(payload);
    let Some(current) = state["current"].as_str().map(str::to_owned) else {
        let earlier = history::earlier(ctx, family.history, "", size).await;
        return Ok(draw(family, state, earlier));
    };
    history::show_new(ctx, family.history, &current, size, |earlier| draw(family, state, earlier)).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let family = if command == "generate-private-ipv6-prefix" { &IPV6 } else { &IPV4 };
    match op {
        RUN => {
            *state = json!({"pool": ALL});
            renew(ctx, family, payload, state).await
        }
        ACT => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(sdk::unchanged());
            };
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to the clipboard").await,
                "new" => renew(ctx, family, payload, state).await,
                "pool" => {
                    let chosen = &payload["formValues"]["value"];
                    if *chosen == state["pool"] {
                        return Ok(sdk::unchanged());
                    }
                    state["pool"] = chosen.clone();
                    renew(ctx, family, payload, state).await
                }
                _ => {
                    let current = ui::text(state, "current").to_owned();
                    if !history::change(ctx, family.history, &verb, &data, &current).await? {
                        return Ok(sdk::unchanged());
                    }
                    let earlier = history::earlier(ctx, family.history, &current, history::size(payload)).await;
                    Ok(draw(family, state, earlier))
                }
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlaps(family: &Family, a: Prefix, b: Prefix) -> bool {
        let bits = family.bits - a.length.min(b.length);
        a.address.checked_shr(bits) == b.address.checked_shr(bits)
    }

    fn parse(text: &str) -> Prefix {
        let (address, length) = text.split_once('/').unwrap();
        let address = match address.parse::<Ipv4Addr>() {
            Ok(v4) => u128::from(u32::from(v4)),
            Err(_) => address.parse::<Ipv6Addr>().unwrap().into(),
        };
        Prefix { address, length: length.parse().unwrap() }
    }

    #[test]
    fn prefixes_lie_in_a_pool_and_avoid_the_defaults() {
        for (family, lengths) in [(&IPV4, [8 + 2, 12, 16, 20, 24, 32]), (&IPV6, [10, 32, 48, 56, 64, 128])] {
            for length in lengths {
                for _ in 0..300 {
                    let text = family.random(family.pools, length).unwrap();
                    let made = parse(&text);
                    assert_eq!((family.text(made), made.length), (text.clone(), length));
                    assert!(family.pools.iter().any(|pool| pool.length <= length && overlaps(family, *pool, made)), "{text}");
                    assert!(!family.avoid.iter().any(|range| overlaps(family, *range, made)), "{text}");
                    let host = 1_u128.checked_shl(family.bits - length).unwrap_or(0).wrapping_sub(1);
                    assert_eq!(made.address & host, 0, "{text}");
                }
            }
        }
    }

    #[test]
    fn free_subnets_are_counted_exactly() {
        let count = |pool: Prefix, length: u32| IPV4.free(pool, length).iter().map(|(a, b)| b - a + 1).sum::<u128>();
        // 256 networks in 192.168.0.0/16 minus five common ones.
        assert_eq!(count(IPV4.pools[2], 24), 251);
        assert_eq!(count(IPV4.pools[1], 16), 15);
        // 65,536 minus two /24, six /16 and one /12.
        assert_eq!(count(IPV4.pools[0], 24), 65536 - 2 - 6 * 256 - 4096);
    }

    #[test]
    fn impossible_lengths_say_why() {
        let problem = |pools: &[Prefix], length: u32| IPV4.random(pools, length).unwrap_err();
        assert!(problem(IPV4.pools, 33).contains("longest is /32"));
        assert!(problem(IPV4.pools, 7).contains("does not fit"));
        assert!(problem(&IPV4.pools[2..], 17).contains("overlaps") || IPV4.random(&IPV4.pools[2..], 17).is_err());
        assert!(problem(&IPV4.pools[2..], 16).contains("overlaps"));
        assert!(IPV6.random(IPV6.pools, 129).is_err() && IPV6.random(IPV6.pools, 8).is_err());
        // Both halves hold one of the reserved Global IDs.
        assert!(IPV6.random(IPV6.pools, 9).unwrap_err().contains("overlaps"));
    }

    #[test]
    fn the_length_argument_is_checked() {
        let read = |text: &str| length(&IPV6, &json!({"argumentValues": {"length": text}}));
        assert_eq!((read(""), read(" /56 "), read("64")), (Ok(48), Ok(56), Ok(64)));
        for bad in ["//4", "+4", "-1", "abc", "4000", "６４", "/"] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }
}
