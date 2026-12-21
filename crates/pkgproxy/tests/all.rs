// The one test program of the crate `pkgproxy`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

mod common;

// Test files: one module each.

mod api_surface;

mod cargo;

mod cargo_client;

mod cargo_config;

mod cargo_toml;

mod clients;

mod i326_not_found_path;

mod limits;

mod npm_tarball_links;

mod redirects;

mod refusals;

mod retry;

mod rewrite;

mod rewrite_memory;

mod robustness;

mod routing;

mod secret;

mod streaming;

mod uid_split;
