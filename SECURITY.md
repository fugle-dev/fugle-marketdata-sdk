# Security Policy

## Reporting a vulnerability

Please do not report security vulnerabilities through public issues,
discussions or pull requests.

Report them privately through GitHub instead: open the
[Security tab](https://github.com/fugle-dev/fugle-marketdata-sdk/security) of
this repository and choose **Report a vulnerability**. Only the maintainers
can see the report.

Include as much of the following as you can:

- the affected package and version (for example `fugle-marketdata` 3.0.0 on
  PyPI, or `Fugle.MarketData` on NuGet);
- the language, runtime version and operating system;
- what an attacker can do, and the steps or code to reproduce it.

We will acknowledge the report, keep you updated while we work on a fix, and
coordinate the disclosure with you. Please give us a chance to release a fix
before you disclose the issue publicly.

Reports about the legacy SDKs (`fugle-marketdata` 2.x on PyPI and
`@fugle/marketdata` 1.x on npm) are welcome here too, even though their source
lives in other repositories.

## Supported versions

Security fixes are released for the latest version of each track. Upgrade to
it to receive them; older versions on the same track are not patched.

| Package | Track | Security fixes |
|---|---|---|
| Python `fugle-marketdata`, Node.js `@fugle/marketdata` | 3.x | Latest release |
| C# `Fugle.MarketData`, Go module | UniFFI 1.x | Latest release |
| C++ tarballs | UniFFI 1.x | Best effort (experimental) |
| Rust `fugle-marketdata`, `fugle-marketdata-core` | 0.9.x | Latest release |
| Python `fugle-marketdata` 2.x, Node.js `@fugle/marketdata` 1.x (legacy) | — | Until 6 months after 3.0.0 is released |
| Java | — | Not published |

Until 3.0.0 is released, fixes ship in the next release candidate.

See the [support policy](docs/support-policy.md) for supported runtimes,
platforms and the legacy maintenance window.
