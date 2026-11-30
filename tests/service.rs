//! The capabilities GameCore believes the service keeps (`SERVICE_CAPABILITIES` in
//! src/free.rs, by which `gamecore check` and `gamecore hardware` judge a sysctl that asks for
//! one) are those of the unit of the packages and of the NixOS module. The files are read as
//! text: the Nix package builds from `src/` alone, so the crate itself cannot include them.

use std::fs;
use std::path::PathBuf;

fn read(path: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The quoted words of the list assigned after `start`: `start … = [ … ]`.
fn listed(text: &str, start: &str) -> Vec<String> {
    let at = text.find(start).unwrap_or_else(|| panic!("no {start}"));
    let rest = &text[at + start.len()..];
    let rest = &rest[rest.find('=').unwrap()..];
    let list = &rest[rest.find('[').unwrap() + 1..rest.find(']').unwrap()];
    list.split(|c: char| c == ',' || c.is_whitespace())
        .map(|word| word.trim_matches('"'))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn the_service_keeps_the_capabilities_gamecore_judges_by() {
    let believed = listed(&read("src/free.rs"), "pub const SERVICE_CAPABILITIES");
    let unit: Vec<String> = read("data/gamecore.service")
        .lines()
        .filter_map(|line| line.strip_prefix("CapabilityBoundingSet="))
        .flat_map(|value| {
            value
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    let module = listed(&read("nix/module.nix"), "CapabilityBoundingSet");
    assert!(!believed.is_empty());
    assert_eq!(unit, believed, "data/gamecore.service");
    assert_eq!(module, believed, "nix/module.nix");
}
