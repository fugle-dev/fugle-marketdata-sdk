//! marketdata-js: NAPI-RS bindings for marketdata-core
//!
//! This crate provides Node.js bindings for the marketdata-core library,
//! enabling JavaScript/TypeScript developers to access Fugle market data APIs.
//!
//! # Features
//!
//! - REST client for stock and FutOpt market data
//! - Type-safe error handling with error codes
//! - Automatic TypeScript type definitions
//!
//! # Usage (JavaScript/TypeScript)
//!
//! ```javascript
//! const { RestClient } = require('@fugle/marketdata');
//!
//! const client = new RestClient({ apiKey: 'your-api-key' });
//! async function main() {
//!   const quote = await client.stock.intraday.quote('2330');
//!   console.log(quote);
//! }
//! main().catch(console.error);
//! ```

#![deny(clippy::all)]
// The napi surface mirrors the JavaScript call signature one-to-one: each
// optional JS argument is a separate Rust parameter, because napi-rs has no
// way to express "an options object" other than as positional parameters.
// Collapsing them into a struct to satisfy the lint would change the public
// JavaScript API, which is the one thing these bindings must not do.
#![allow(clippy::too_many_arguments)]

mod client;
mod errors;
mod options;
mod websocket;

// Re-export NAPI-RS types
pub use client::*;
pub use errors::*;
pub use websocket::*;

#[cfg(test)]
mod tests {
    /// The names of the `#[napi]` functions in `source` declared `async`.
    fn exported_async_fns(source: &str) -> Vec<String> {
        let mut found = Vec::new();
        for start in ["#[napi]", "#[napi(", "#[napi_derive::napi"] {
            for (at, _) in source.match_indices(start) {
                // The item the attribute is on: past it and what follows it.
                let mut item = &source[at..];
                loop {
                    item = item.trim_start();
                    if item.starts_with("#[") {
                        item = after_attribute(item);
                    } else if item.starts_with("//") {
                        item = item.split_once('\n').map_or("", |(_, rest)| rest);
                    } else {
                        break;
                    }
                }
                let signature = item.split(['(', '<', '{', ';']).next().unwrap_or_default();
                if let Some((_, name)) = signature.split_once("async fn ") {
                    found.push(name.trim().to_string());
                }
            }
        }
        found
    }

    /// `source` after the attribute it starts with.
    fn after_attribute(source: &str) -> &str {
        let mut depth = 0;
        for (at, c) in source.char_indices() {
            match c {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[at + 1..];
                    }
                }
                _ => {}
            }
        }
        ""
    }

    /// The future of a `#[napi] async fn` keeps references to its JavaScript
    /// arguments, `this` included, and napi aborts the process when they are
    /// not released on the JavaScript thread, as after a worker has ended
    /// (#519). Take `env: &Env`, clone what the future needs, and return
    /// `env.spawn_future(...)`: it accepts no borrow.
    #[test]
    fn no_exported_function_is_async() {
        let sources = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut exports = 0;
        for entry in std::fs::read_dir(sources).unwrap() {
            let path = entry.unwrap().path();
            let source = std::fs::read_to_string(&path).unwrap();
            // The examples in the test below are not exports.
            let source = source.split("\n#[cfg(test)]\nmod tests").next().unwrap_or_default();
            exports += source.matches("\n    #[napi").count();
            let found = exported_async_fns(source);
            assert!(found.is_empty(), "{}: {found:?} must return env.spawn_future(...) instead", path.display());
        }
        assert!(exports > 50, "found only {exports} exports: the check reads the wrong files");
    }

    #[test]
    fn the_check_sees_async_exports_in_every_form() {
        let source = r#"
            #[napi]
            pub async fn plain(&self) {}
            #[napi(ts_return_type = "Promise<number>")]
            #[allow(dead_code)]
            /// Documented here.
            pub async fn with_arguments<'a>(&self) {}
            #[napi(
                ts_return_type = "Promise<number>",
            )]
            pub async fn over_lines(
            #[napi] pub async fn on_one_line() {}
            #[napi_derive::napi]
            pub async fn by_path() {}
            #[napi(ts_return_type = "string[]")]
            pub fn sync(&self) {}
            async fn not_exported() {}
        "#;
        let mut found = exported_async_fns(source);
        found.sort();
        assert_eq!(found, ["by_path", "on_one_line", "over_lines", "plain", "with_arguments"]);
    }
}
