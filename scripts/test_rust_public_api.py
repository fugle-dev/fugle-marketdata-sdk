#!/usr/bin/env python3
"""Tests for scripts/rust-public-api.py.

Run with `python3 scripts/test_rust_public_api.py`. Nothing here runs cargo:
the core crate's `cargo public-api` output is a small hand-written sample in the
format the tool prints.
"""
from __future__ import annotations

import importlib.util
import re
import tomllib
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("rust-public-api.py")
ROOT = SCRIPT.parent.parent
spec = importlib.util.spec_from_file_location("rust_public_api", SCRIPT)
api = importlib.util.module_from_spec(spec)
spec.loader.exec_module(api)

FACADE = """\
#![doc = include_str!("../README.md")]
// pub use marketdata_core::Hidden;
#[doc(inline)]
pub use marketdata_core::{Config, LIMIT};
pub use marketdata_core::error_code;
/// Docs.
pub mod websocket {
    #[doc(inline)]
    pub use marketdata_core::websocket::Config;
}
/// ```compile_fail
/// use fugle_marketdata::Manager;
/// ```
#[cfg(doctest)]
struct NotExported;
"""

# `Config` is declared at two paths, its members are listed under a third (the
# module it is defined in), and unlisted items surround it.
CORE = """\
pub mod marketdata_core
pub mod marketdata_core::error_code
pub const marketdata_core::error_code::AUTH: i32
pub mod marketdata_core::websocket
pub mod marketdata_core::websocket::config
#[non_exhaustive] pub struct marketdata_core::websocket::Config
pub marketdata_core::websocket::Config::url: alloc::string::String
impl marketdata_core::websocket::config::Config
pub fn marketdata_core::websocket::config::Config::new(&str) -> Self
impl core::clone::Clone for marketdata_core::websocket::config::Config
pub fn marketdata_core::websocket::config::Config::clone(&self) -> marketdata_core::websocket::config::Config
pub fn marketdata_core::websocket::helper()
pub struct marketdata_core::websocket::Manager
pub marketdata_core::websocket::Manager::len: usize
#[non_exhaustive] pub struct marketdata_core::Config
pub marketdata_core::Config::url: alloc::string::String
impl marketdata_core::websocket::config::Config
pub fn marketdata_core::websocket::config::Config::new(&str) -> Self
impl core::clone::Clone for marketdata_core::websocket::config::Config
pub fn marketdata_core::websocket::config::Config::clone(&self) -> marketdata_core::websocket::config::Config
pub const marketdata_core::LIMIT: u64
"""


# A builder with a lifetime and a factory with a type state, whose members carry
# the generics in their path.
GENERIC_FACADE = """\
pub use marketdata_core::rest::Builder;
pub use marketdata_core::{Factory, Unset};
"""

GENERIC_CORE = """\
pub mod marketdata_core
pub mod marketdata_core::rest
pub struct marketdata_core::rest::Builder<'a>
impl<'a> marketdata_core::rest::Builder<'a>
pub fn marketdata_core::rest::Builder<'a>::odd_lot(self, bool) -> Self
pub fn marketdata_core::rest::Builder<'a>::send(self) -> core::result::Result<(), ()>
pub mod marketdata_core::websocket
pub mod marketdata_core::websocket::factory
pub struct marketdata_core::Factory<S>
impl marketdata_core::websocket::factory::Factory<marketdata_core::Unset>
pub fn marketdata_core::websocket::factory::Factory<marketdata_core::Unset>::new() -> Self
impl<S> marketdata_core::websocket::factory::Factory<S>
pub fn marketdata_core::websocket::factory::Factory<S>::base_url(self, &str) -> Self
pub fn marketdata_core::websocket::factory::Factory<S>::map<F: core::ops::function::Fn(u8) -> alloc::vec::Vec<u8>>(self, F) -> Self
pub struct marketdata_core::Unset
pub struct marketdata_core::websocket::Manager
"""


class TestGenericTypes(unittest.TestCase):
    def render(self, core=GENERIC_CORE):
        return api.render(GENERIC_FACADE, core)

    def test_members_are_kept(self):
        out = self.render()
        for line in (
            "pub fn fugle_marketdata::Builder<'a>::odd_lot(self, bool) -> Self",
            "pub fn fugle_marketdata::Builder<'a>::send(self) -> core::result::Result<(), ()>",
            "pub fn fugle_marketdata::Factory<fugle_marketdata::Unset>::new() -> Self",
            "pub fn fugle_marketdata::Factory<S>::base_url(self, &str) -> Self",
            "pub fn fugle_marketdata::Factory<S>::map<F: core::ops::function::Fn(u8) -> alloc::vec::Vec<u8>>(self, F) -> Self",
        ):
            with self.subTest(line=line):
                self.assertIn(line + "\n", out)

    def test_renaming_or_changing_a_member_shows(self):
        for old, new in (
            ("::odd_lot(self, bool)", "::odd_lot(self, u8)"),
            ("::odd_lot(", "::oddlot("),
            ("::base_url(", "::url("),
            ("::base_url(self, &str)", "::base_url(self, u8)"),
            ("Unset>::new()", "Unset>::new(u8)"),
        ):
            with self.subTest(new=new):
                self.assertIn(old, GENERIC_CORE)
                self.assertNotEqual(self.render(GENERIC_CORE.replace(old, new)), self.render())

    def test_a_generic_member_naming_an_unlisted_item_is_an_error(self):
        for old in ("::odd_lot(self, bool)", "::base_url(self, &str)", "Unset>::new()"):
            leaking = GENERIC_CORE.replace(old, old.split("(")[0] + "(marketdata_core::websocket::Manager)")
            with self.subTest(old=old), self.assertRaisesRegex(api.Error, "marketdata_core::websocket::Manager"):
                self.render(leaking)

    def test_a_line_that_cannot_be_placed_is_an_error(self):
        for line in (
            # no declaration or module for its parent
            "pub fn marketdata_core::rest::Other<'a>::send(self)",
            # not a path of the crate
            "pub fn &'a str::from(u8) -> Self",
            "pub gadget marketdata_core::rest::Builder",
            "something else",
            "pub fn marketdata_core::rest::Builder<'a::send(self)",
        ):
            with self.subTest(line=line), self.assertRaises(api.Error):
                self.render(GENERIC_CORE + line + "\n")


class TestExports(unittest.TestCase):
    def test_names_with_their_modules(self):
        self.assertEqual(
            api.exports(FACADE),
            [
                ("fugle_marketdata::Config", "marketdata_core::Config"),
                ("fugle_marketdata::LIMIT", "marketdata_core::LIMIT"),
                ("fugle_marketdata::error_code", "marketdata_core::error_code"),
                ("fugle_marketdata::websocket::Config", "marketdata_core::websocket::Config"),
            ],
        )

    def test_anything_but_named_re_exports_is_an_error(self):
        for source in (
            "pub use marketdata_core::*;",
            "pub use marketdata_core::{Config as Other};",
            "pub use marketdata_core::{websocket::{Config}};",
            "pub use serde_json::Value;",
            "pub fn helper() {}",
            "pub struct Own;",
            "pub mod m { pub use marketdata_core::Config;",
        ):
            with self.subTest(source=source), self.assertRaises(api.Error):
                api.exports(source)

    def test_the_real_facade_can_be_read(self):
        names = dict(api.exports((ROOT / api.FACADE).read_text()))
        self.assertIn("fugle_marketdata::rest::stock::intraday::QuoteRequestBuilder", names)
        self.assertNotIn("fugle_marketdata::AsyncRuntime", names)


class TestRender(unittest.TestCase):
    def test_keeps_only_the_listed_items_with_facade_paths(self):
        self.assertEqual(
            api.render(FACADE, CORE),
            api.HEADER
            + """
pub use fugle_marketdata::websocket::Config = fugle_marketdata::Config
#[non_exhaustive] pub struct fugle_marketdata::Config
pub fugle_marketdata::Config::url: alloc::string::String
impl fugle_marketdata::Config
pub fn fugle_marketdata::Config::new(&str) -> Self
impl core::clone::Clone for fugle_marketdata::Config
pub fn fugle_marketdata::Config::clone(&self) -> fugle_marketdata::Config

pub const fugle_marketdata::LIMIT: u64

pub mod fugle_marketdata::error_code
pub const fugle_marketdata::error_code::AUTH: i32
""",
        )

    def test_a_changed_field_of_a_listed_type_shows(self):
        changed = CORE.replace("Config::url: alloc::string::String", "Config::url: u32")
        self.assertNotEqual(api.render(FACADE, changed), api.render(FACADE, CORE))

    def test_a_changed_unlisted_item_does_not_show(self):
        changed = CORE.replace("Manager::len: usize", "Manager::len: u64").replace("helper()", "helper(u8)")
        self.assertEqual(api.render(FACADE, changed), api.render(FACADE, CORE))

    def test_a_signature_naming_an_unlisted_item_is_an_error(self):
        leaking = CORE.replace(
            "Config::url: alloc::string::String", "Config::url: marketdata_core::websocket::Manager"
        )
        with self.assertRaisesRegex(api.Error, "marketdata_core::websocket::Manager"):
            api.render(FACADE, leaking)

    def test_a_listed_item_the_core_output_lacks_is_an_error(self):
        with self.assertRaisesRegex(api.Error, "marketdata_core::Gone"):
            api.render("pub use marketdata_core::Gone;", CORE)


class TestAgainstTheRepo(unittest.TestCase):
    def test_every_request_builder_in_the_snapshot_has_send(self):
        snapshot = (ROOT / api.SNAPSHOT).read_text()
        builders = [
            shown
            for shown, _ in api.exports((ROOT / api.FACADE).read_text())
            if shown.endswith("RequestBuilder")
        ]
        self.assertTrue(builders)
        for builder in builders:
            with self.subTest(builder=builder):
                self.assertRegex(snapshot, rf"(?m)^pub (?:async )?fn {builder}(?:<[^>]*>)?::send\(")

    def test_the_paths_in_core_examples_are_exported(self):
        """Core doc examples shown in this crate's docs spell its paths, but
        compile against the core crate, so check the paths exist here too."""
        exported = {shown for shown, _ in api.exports((ROOT / api.FACADE).read_text())}
        seen = 0
        for source in sorted((ROOT / "core/src").rglob("*.rs")):
            for line in source.read_text().splitlines():
                used = re.match(r"\s*//[/!] (?:# )?use (fugle_marketdata::[^;]+);", line)
                if not used:
                    continue
                prefix, brace, names = used[1].partition("{")
                for name in names.rstrip("}").split(",") if brace else [""]:
                    with self.subTest(source=source.name, path=prefix + name.strip()):
                        self.assertIn(prefix + name.strip(), exported)
                        seen += 1
        self.assertTrue(seen)

    def test_core_features_are_the_ones_the_facade_offers(self):
        features = tomllib.loads((ROOT / "rust/Cargo.toml").read_text())["features"]
        forwarded = {f.removeprefix("marketdata-core/") for fs in features.values() for f in fs}
        self.assertEqual(set(api.CORE_FEATURES.split(",")), forwarded)

    def test_the_workflow_installs_the_toolchain_the_script_runs(self):
        workflow = (ROOT / ".github/workflows/public-api.yml").read_text()
        self.assertIn(f"toolchain: {api.TOOLCHAIN}\n", workflow)

    def test_inputs_cover_the_sources(self):
        inputs = api.inputs()
        for path in (api.FACADE, api.SNAPSHOT, "Cargo.lock", "core/src/lib.rs", "scripts/rust-public-api.py"):
            self.assertIn(path, inputs)


if __name__ == "__main__":
    unittest.main()
