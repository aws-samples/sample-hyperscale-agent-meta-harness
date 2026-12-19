// The one test program of the crate `research-api`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

mod job_support;

#[path = "support/net_fake.rs"]
mod net_fake;

#[path = "support/net_gateway.rs"]
mod net_gateway;

#[path = "support/net_keys.rs"]
mod net_keys;

mod support;

// Test files: one module each.

mod aws_adapters;

mod b639_direct_invoke;

mod b654_page_marker;

mod b776w_fetch_urls;

mod b776w_stage_rate;

mod job_archive;

mod job_archive_names;

mod job_archive_prop;

mod job_licence;

mod job_odd_names;

mod job_run;

mod job_secret_content;

mod lambda_auto;

mod lambda_glue;

mod net_agentcore;

mod net_auto;

mod net_github;

mod net_http;

mod net_metrics;

mod net_providers;

mod net_scan;

mod net_secret;

mod net_tavily;

mod net_tavily_reread;

mod route_agentcore;

mod route_auto;

mod route_fetch;

mod route_key_state;

mod route_repo;

mod route_search;

mod route_secret;

mod i431_archive_norm_hash;
