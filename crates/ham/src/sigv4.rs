//! SigV4 signing for `/v1`. Credentials come from the profile of the config's `awsProfile`,
//! else the environment and then `AWS_PROFILE` or the default profile. The setting `aws_env_credentials = "first"` (or
//! `HAMH_AWS_ENV_CREDENTIALS=first`, issue 1472) puts a complete pair of `AWS_*` environment credentials before a named profile: they sign,
//! and no `credential_process` and no AWS CLI runs; an incomplete pair never displaces the named profile. A static-key or `credential_process` profile is read by the
//! aws-config profile provider. An IAM Identity Center (SSO) or assume-role profile (kinds by [`crate::awsprofile`]) is read by running
//! the AWS CLI ([`crate::awscli`]: `aws configure export-credentials`, 30 seconds at most), which prints what a `credential_process`
//! program prints; the expiry check below is the same for every source. Credentials are cached until five minutes before their expiry.
//! The cache is a [`Registry`] that the client makes once per command and shares between the signers of all its backends: one source per
//! profile, resolved once (issue 1472).
//! aws-config is built without its HTTPS client (S11), and its providers get an HTTP client that refuses every call, so a profile that
//! must call STS, SSO or IMDS itself is refused with [`NO_NETWORK`] (without it, the IMDS client aws-config builds eagerly panics when
//! cargo did not unify in an HTTPS client).

use aws_config_client::Region;
use aws_config_client::environment::EnvironmentVariableCredentialsProvider;
use aws_config_client::environment::region::EnvironmentVariableRegionProvider;
use aws_config_client::meta::credentials::CredentialsProviderChain;
use aws_config_client::meta::region::RegionProviderChain;
use aws_config_client::profile::{ProfileFileCredentialsProvider, ProfileFileRegionProvider};
use aws_config_client::provider_config::ProviderConfig;
use aws_credential_types::Credentials;
use aws_credential_types::provider::error::CredentialsError;
use aws_credential_types::provider::{ProvideCredentials, SharedCredentialsProvider};
use aws_sigv4::http_request::{SignableBody, SignableRequest, SigningSettings, sign};
use aws_sigv4::sign::v4;
use aws_smithy_runtime_api::client::http::{
    HttpConnector, HttpConnectorFuture, SharedHttpConnector, http_client_fn,
};
use aws_smithy_runtime_api::client::orchestrator::HttpRequest;
use aws_smithy_runtime_api::client::result::ConnectorError;
use ham_core::config::AwsEnvCredentials;
use std::collections::HashMap;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

use crate::awscli;
use crate::awsprofile::{self, ProfileKind};
use crate::http::TransportError;

pub const SERVICE: &str = "execute-api";
/// Cached credentials are replaced this long before they expire.
const REFRESH_BEFORE: Duration = Duration::from_secs(300);
/// A failed AWS CLI run is remembered this long, so that the requests of one command (`ham doctor` signs four) do not each wait for the
/// AWS CLI again, 30 seconds apiece when it hangs. A person who signs in and retries is served again after this time.
const FAILURE_MEMORY: Duration = Duration::from_secs(5);
/// Why a profile whose credentials need STS, SSO or IMDS is refused.
pub const NO_NETWORK: &str = "ham makes no network calls for credentials: use a credential_process \
profile, an SSO or assume-role profile (ham asks the AWS CLI, version 2.9.0 or later), static keys or the AWS_* environment variables";
/// What to do when a profile's `credential_process` exits 0 and prints something that is not credentials JSON. (When it exits
/// non-zero, aws-config puts the process's own stderr in the text, which says what to do: `aws sso login` for an ended SSO sign-in.)
const PROCESS_OUTPUT_HINT: &str = "Run the profile's credential_process command in a terminal: it must print the credentials as JSON, \
as `aws configure export-credentials --format process` does";

/// The credential providers' HTTP client: every call fails with [`NO_NETWORK`].
#[derive(Debug)]
struct NoNetwork;

impl HttpConnector for NoNetwork {
    fn call(&self, _request: HttpRequest) -> HttpConnectorFuture {
        HttpConnectorFuture::ready(Err(ConnectorError::other(NO_NETWORK.into(), None)))
    }
}

/// With the Region, so an STS or SSO call reaches the refusing client and fails with its reason.
fn provider_config(region: &str) -> ProviderConfig {
    ProviderConfig::without_region()
        .with_region(Some(Region::new(region.to_string())))
        .with_http_client(http_client_fn(|_, _| SharedHttpConnector::new(NoNetwork)))
}

/// What one source of credentials is. A source is shared by every signer of one client that uses it ([`Registry`], issue 1472); its own
/// lock makes its resolution single-flight.
enum How {
    Static(Credentials),
    Provider {
        provider: SharedCredentialsProvider,
        cached: Mutex<ProviderCache>,
    },
    /// An SSO or assume-role profile: the AWS CLI exports its credentials.
    AwsCli {
        profile: String,
        kind: ProfileKind,
        cache: Mutex<AwsCliCache>,
    },
    /// The `AWS_*` environment variables, selected by `aws_env_credentials = "first"` (issue 1472): read by ham with the names and the
    /// blank rule of aws-config's environment provider, and `AWS_CREDENTIAL_EXPIRATION` as their expiry.
    Environment {
        env: EnvFn,
        cached: Mutex<ProviderCache>,
    },
}

struct Source {
    how: How,
    /// The resolutions of the registry the source belongs to: each run of a provider, of the AWS CLI or each read of the environment.
    resolutions: Arc<std::sync::atomic::AtomicU64>,
}

impl Source {
    fn of(how: How) -> Self {
        Self {
            how,
            resolutions: Arc::default(),
        }
    }

    fn counted(&self) {
        self.resolutions
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A reader of the environment: the process environment in the client, another one in a test of the registry.
type EnvFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What a source is kept by in a [`Registry`]: its kind and the profile it reads (for the chain without a named profile, the value of
/// `AWS_PROFILE` or `default`). The Region is not part of it: no supported source resolves differently per Region (one that would call STS
/// or SSO is refused with [`NO_NETWORK`] in every Region).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SourceKey {
    Environment,
    AwsCli(String),
    Profile(String),
    Chain(String),
}

/// The credential sources of one client (issue 1472): made once with the client's plane factory, shared by the signer of every backend and
/// by the rebuild of a backend that could not be built, and never a process-wide static. It holds one source for each [`SourceKey`], so two
/// backends of one command that name the same profile run its `credential_process` or the AWS CLI once, and again only when the cached
/// credentials are within five minutes of their expiry or after a failure. The registry's own lock is held only to find or add a source,
/// never across an await. Nothing is written to disk.
#[derive(Clone)]
pub struct Registry {
    sources: Arc<std::sync::Mutex<HashMap<SourceKey, Arc<Source>>>>,
    env: EnvFn,
    resolutions: Arc<std::sync::atomic::AtomicU64>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry").finish_non_exhaustive()
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    /// A registry that reads the process environment.
    pub fn new() -> Self {
        Self::with_env(|k| std::env::var(k).ok())
    }

    /// A registry that reads the environment through `env` (a test gives the variables it needs; the crate forbids changing its own).
    pub fn with_env(env: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        Self {
            sources: Arc::default(),
            env: Arc::new(env),
            resolutions: Arc::default(),
        }
    }

    /// How many times a source of this registry resolved credentials: ran a provider or the AWS CLI, or read the environment.
    pub fn resolutions(&self) -> u64 {
        self.resolutions.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The source of `key`, made by `how` when the registry holds none yet.
    fn source(&self, key: SourceKey, how: impl FnOnce() -> How) -> Arc<Source> {
        let mut sources = self.sources.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(sources.entry(key).or_insert_with(|| {
            Arc::new(Source {
                how: how(),
                resolutions: Arc::clone(&self.resolutions),
            })
        }))
    }
}

/// What the AWS CLI gave last: the credentials, or the way it failed and when (a failure is remembered for [`FAILURE_MEMORY`]).
#[derive(Default)]
struct AwsCliCache {
    credentials: Option<Credentials>,
    failure: Option<(Instant, String)>,
}

/// What the profile provider gave last: the credentials, and the text of the first failure since the last success (issue 1272).
///
/// The provider of a profile builds its chain once, on the first ask. When that build fails (a profile the AWS files do not define), the SDK
/// keeps no error: it answers every later ask with `CredentialsError::Unhandled` and the words "initialization error already taken", so every
/// call after the first named that in place of the cause. An `Unhandled` answer after a kept failure gives the kept text again. Any other
/// answer is the provider's own: a credential process that failed once is asked again on the next call, as before.
#[derive(Default)]
struct ProviderCache {
    credentials: Option<Credentials>,
    failure: Option<String>,
}

/// The variable of the expiry of the environment credentials. aws-config 1.12.0 does not read it, so ham does, when the environment is the
/// source selected.
pub const EXPIRATION_VAR: &str = "AWS_CREDENTIAL_EXPIRATION";

/// A value of `env` that is set and not only blanks (aws-config's own rule for the key and the secret).
fn not_blank(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    env(name).filter(|v| !v.trim().is_empty())
}

/// True when the environment holds an access key and its secret under the names aws-config 1.12.0's `EnvironmentVariableCredentialsProvider`
/// reads (`AWS_ACCESS_KEY_ID`, then `AWS_SECRET_ACCESS_KEY` with the fallback `SECRET_ACCESS_KEY`; a blank value counts as unset).
fn environment_keys_set_in(env: &dyn Fn(&str) -> Option<String>) -> bool {
    not_blank(env, "AWS_ACCESS_KEY_ID").is_some()
        && (not_blank(env, "AWS_SECRET_ACCESS_KEY").is_some()
            || not_blank(env, "SECRET_ACCESS_KEY").is_some())
}

/// [`environment_keys_set_in`] of the process environment.
fn environment_keys_set() -> bool {
    environment_keys_set_in(&|k| std::env::var(k).ok())
}

/// Whether the `AWS_*` environment credentials sign in place of the profile `profile` names under `policy` (issue 1472): `first`, a named
/// profile and a complete pair in the process environment. The doctor's identity line and the hint of a lapsed sign-in say so then.
pub fn environment_wins(profile: Option<&str>, policy: AwsEnvCredentials) -> bool {
    policy == AwsEnvCredentials::First
        && profile.is_some_and(|p| !p.is_empty())
        && environment_keys_set()
}

/// The credentials of the environment: the pair, `AWS_SESSION_TOKEN` when it is set and `AWS_CREDENTIAL_EXPIRATION` as the expiry (RFC 3339,
/// `Z` or an offset; absent is no expiry). A value of the expiry that is not such a time is refused with a sentence that names the variable,
/// never the value.
fn environment_credentials(env: &dyn Fn(&str) -> Option<String>) -> Result<Credentials, String> {
    let (Some(key), Some(secret)) = (
        not_blank(env, "AWS_ACCESS_KEY_ID"),
        not_blank(env, "AWS_SECRET_ACCESS_KEY").or_else(|| not_blank(env, "SECRET_ACCESS_KEY")),
    ) else {
        return Err(
            "the AWS_* environment variables hold no access key and secret; export them again and start the command again"
                .into(),
        );
    };
    let token = not_blank(env, "AWS_SESSION_TOKEN").map(|t| t.trim().to_string());
    let expiry = match not_blank(env, EXPIRATION_VAR) {
        None => None,
        Some(v) => Some(parse_rfc3339(v.trim()).ok_or_else(|| {
            format!(
                "{EXPIRATION_VAR} is not a time in RFC 3339 form (such as 2026-01-31T12:00:00Z); export the credentials again, or unset {EXPIRATION_VAR}"
            )
        })?),
    };
    Ok(Credentials::new(key, secret, token, expiry, "Environment"))
}

/// A time in RFC 3339 form, `YYYY-MM-DDTHH:MM:SS` with optional fractions of a second and `Z` or an offset `+HH:MM`/`-HH:MM`.
fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| -> Option<i64> {
        let t = s.get(r)?;
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())?
    };
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &frac[digits..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let o = rest.as_bytes();
            if o.len() != 6 || o[3] != b':' {
                return None;
            }
            let oh: i64 = rest[1..3]
                .parse()
                .ok()
                .filter(|_| rest[1..3].bytes().all(|c| c.is_ascii_digit()))?;
            let om: i64 = rest[4..6]
                .parse()
                .ok()
                .filter(|_| rest[4..6].bytes().all(|c| c.is_ascii_digit()))?;
            if oh > 23 || om > 59 {
                return None;
            }
            sign * (oh * 3600 + om * 60)
        }
    };
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss - offset).ok()?;
    UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

/// The profile to run the AWS CLI for, and its kind: the named profile, else (when no keys are in the environment) `AWS_PROFILE` or the
/// default profile, in each case only when it is an SSO or assume-role profile.
fn aws_cli_profile(
    profile: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<(String, ProfileKind)> {
    let name = match profile {
        Some(p) => p.to_string(),
        None if environment_keys_set_in(env) => return None,
        None => chain_profile(env),
    };
    let kind = awsprofile::profile_kind(&name);
    kind.uses_aws_cli().then_some((name, kind))
}

/// The profile the chain reads when no profile is named: `AWS_PROFILE`, else `default`.
fn chain_profile(env: &dyn Fn(&str) -> Option<String>) -> String {
    env("AWS_PROFILE")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "default".to_string())
}

pub struct Signer {
    region: String,
    source: Arc<Source>,
}

impl std::fmt::Debug for Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Signer")
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// The words of a refusal of expired environment credentials (issue 1472).
fn environment_expired(when: &str) -> String {
    format!(
        "the AWS_* environment credentials expired at {when}; export them again and start the command again"
    )
}

impl Signer {
    /// Fixed credentials (tests and callers that already hold credentials).
    pub fn new(region: &str, credentials: Credentials) -> Self {
        Self {
            region: region.to_string(),
            source: Arc::new(Source::of(How::Static(credentials))),
        }
    }

    /// The profile provider for `profile`, or the environment then the default profile. The
    /// Region is `region`, else `AWS_REGION`, else the profile's `region`. [`Signer::from_profile_with`] with the default policy
    /// (`when_no_profile`) and a registry of its own.
    pub async fn from_profile(
        profile: Option<&str>,
        region: Option<&str>,
    ) -> Result<Self, TransportError> {
        Self::from_profile_with(
            profile,
            region,
            AwsEnvCredentials::WhenNoProfile,
            &Registry::new(),
        )
        .await
    }

    /// [`Signer::from_profile`] under `policy` (issue 1472), with its source taken from `registry`, which the signers of one client share:
    /// under `first` a complete pair of `AWS_*` environment credentials signs in place of the named profile, and two signers of one
    /// registry that read the same profile resolve its credentials once. The Region lookup uses the named profile's `region` either way.
    pub async fn from_profile_with(
        profile: Option<&str>,
        region: Option<&str>,
        policy: AwsEnvCredentials,
        registry: &Registry,
    ) -> Result<Self, TransportError> {
        let profile = profile.filter(|p| !p.is_empty());
        let region = match region.filter(|r| !r.is_empty()) {
            Some(r) => r.to_string(),
            None => {
                let mut from_file = ProfileFileRegionProvider::builder();
                if let Some(p) = profile {
                    from_file = from_file.profile_name(p);
                }
                RegionProviderChain::first_try(EnvironmentVariableRegionProvider::new())
                    .or_else(from_file.build())
                    .region()
                    .await
                    .map(|r| r.to_string())
                    .ok_or_else(|| {
                        TransportError::Credentials(
                            "no Region: set region in config.toml, AWS_REGION, or the profile's region"
                                .into(),
                        )
                    })?
            }
        };
        let env = &*registry.env;
        let source = if policy == AwsEnvCredentials::First
            && profile.is_some()
            && environment_keys_set_in(env)
        {
            registry.source(SourceKey::Environment, || How::Environment {
                env: Arc::clone(&registry.env),
                cached: Mutex::new(ProviderCache::default()),
            })
        } else if let Some((name, kind)) = aws_cli_profile(profile, env) {
            registry.source(SourceKey::AwsCli(name.clone()), || How::AwsCli {
                profile: name,
                kind,
                cache: Mutex::new(AwsCliCache::default()),
            })
        } else {
            match profile {
                Some(p) => registry.source(SourceKey::Profile(p.to_string()), || How::Provider {
                    provider: SharedCredentialsProvider::new(
                        ProfileFileCredentialsProvider::builder()
                            .configure(&provider_config(&region))
                            .profile_name(p)
                            .build(),
                    ),
                    cached: Mutex::new(ProviderCache::default()),
                }),
                None => registry.source(SourceKey::Chain(chain_profile(env)), || How::Provider {
                    provider: SharedCredentialsProvider::new(
                        CredentialsProviderChain::first_try(
                            "Environment",
                            EnvironmentVariableCredentialsProvider::new(),
                        )
                        .or_else(
                            "Profile",
                            ProfileFileCredentialsProvider::builder()
                                .configure(&provider_config(&region))
                                .build(),
                        ),
                    ),
                    cached: Mutex::new(ProviderCache::default()),
                }),
            }
        };
        Ok(Self { region, source })
    }

    pub fn region(&self) -> &str {
        &self.region
    }

    async fn credentials(&self) -> Result<Credentials, TransportError> {
        let source = &*self.source;
        match &source.how {
            How::Static(c) => Ok(c.clone()),
            How::Environment { env, cached } => {
                let mut cache = cached.lock().await;
                if !is_fresh(&cache.credentials) {
                    source.counted();
                    let c = environment_credentials(&**env).map_err(TransportError::Credentials)?;
                    cache.credentials = Some(c);
                }
                let c = cache
                    .credentials
                    .clone()
                    .ok_or_else(|| TransportError::Credentials("no credentials".into()))?;
                refuse_expired(&c, environment_expired)?;
                Ok(c)
            }
            How::Provider { provider, cached } => {
                let mut cache = cached.lock().await;
                if !is_fresh(&cache.credentials) {
                    source.counted();
                    let c = match provider.provide_credentials().await {
                        Ok(c) => c,
                        Err(e) => {
                            let why = match (&e, &cache.failure) {
                                (CredentialsError::Unhandled(_), Some(first)) => first.clone(),
                                _ => credentials_failure(error_chain(&e)),
                            };
                            cache.failure = Some(why.clone());
                            return Err(TransportError::Credentials(why));
                        }
                    };
                    cache.failure = None;
                    refuse_expired(&c, |when| {
                        format!(
                            "the credentials expired at {when}. Sign in again (SSO: aws sso login --profile <your SSO profile>), then retry"
                        )
                    })?;
                    cache.credentials = Some(c);
                }
                cache
                    .credentials
                    .clone()
                    .ok_or_else(|| TransportError::Credentials("no credentials".into()))
            }
            How::AwsCli {
                profile,
                kind,
                cache,
            } => {
                let mut cache = cache.lock().await;
                if is_fresh(&cache.credentials) {
                    return cache
                        .credentials
                        .clone()
                        .ok_or_else(|| TransportError::Credentials("no credentials".into()));
                }
                if let Some((at, why)) = &cache.failure
                    && at.elapsed() < FAILURE_MEMORY
                {
                    return Err(TransportError::Credentials(why.clone()));
                }
                source.counted();
                match export_from_aws_cli(profile, *kind).await {
                    Ok(c) => {
                        cache.failure = None;
                        cache.credentials = Some(c.clone());
                        Ok(c)
                    }
                    Err(why) => {
                        cache.failure = Some((Instant::now(), why.clone()));
                        Err(TransportError::Credentials(why))
                    }
                }
            }
        }
    }

    /// The headers SigV4 adds to a request (`authorization`, `x-amz-date` and, with session
    /// credentials, `x-amz-security-token`). `headers` are signed too; `host` comes from `url`.
    pub async fn sign(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<Vec<(String, String)>, TransportError> {
        self.sign_for(SERVICE, method, url, headers, body).await
    }

    /// [`Signer::sign`] for another service (`bedrock-agentcore` for `ham shell`).
    pub async fn sign_for(
        &self,
        service: &str,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<Vec<(String, String)>, TransportError> {
        let creds = self.credentials().await?;
        sign_request_for(
            service,
            &creds,
            &self.region,
            method,
            url,
            headers,
            body,
            SystemTime::now(),
        )
    }
}

/// Signs one request for `execute-api` at `time`.
pub fn sign_request(
    creds: &Credentials,
    region: &str,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    time: SystemTime,
) -> Result<Vec<(String, String)>, TransportError> {
    sign_request_for(SERVICE, creds, region, method, url, headers, body, time)
}

/// Signs one request for `service` at `time`.
#[allow(clippy::too_many_arguments)]
pub fn sign_request_for(
    service: &str,
    creds: &Credentials,
    region: &str,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    time: SystemTime,
) -> Result<Vec<(String, String)>, TransportError> {
    let identity = creds.clone().into();
    let params = v4::SigningParams::builder()
        .identity(&identity)
        .region(region)
        .name(service)
        .time(time)
        .settings(SigningSettings::default())
        .build()
        .map_err(|e| TransportError::Sign(e.to_string()))?
        .into();
    let request = SignableRequest::new(
        method,
        url,
        headers.iter().map(|(k, v)| (k.as_str(), v.as_str())),
        SignableBody::Bytes(body),
    )
    .map_err(|e| TransportError::Sign(e.to_string()))?;
    let (instructions, _signature) = sign(request, &params)
        .map_err(|e| TransportError::Sign(e.to_string()))?
        .into_parts();
    let mut carrier = http::Request::new(());
    instructions.apply_to_request_http1x(&mut carrier);
    Ok(carrier
        .headers()
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_string(),
                v.to_str().unwrap_or_default().to_string(),
            )
        })
        .collect())
}

/// The credentials of an SSO or assume-role profile from the AWS CLI, off the async threads (the command takes up to 30 seconds), with the
/// expiry check every source gets. The error is the sentence for the person.
async fn export_from_aws_cli(profile: &str, kind: ProfileKind) -> Result<Credentials, String> {
    let asked = profile.to_string();
    let c = tokio::task::spawn_blocking(move || {
        awscli::export_credentials(
            &awscli::Program::from_env(),
            &asked,
            kind,
            awscli::TIME_LIMIT,
        )
    })
    .await
    .map_err(|e| format!("the AWS CLI could not be run: {e}"))??;
    match c.expiry().filter(|e| *e <= SystemTime::now()) {
        Some(expiry) if kind == ProfileKind::Sso => Err(format!(
            "the credentials expired at {}. Run: aws sso login --profile {profile}",
            utc_text(expiry)
        )),
        Some(expiry) => Err(format!(
            "the credentials expired at {}. Sign in again, then retry",
            utc_text(expiry)
        )),
        None => Ok(c),
    }
}

/// True while cached credentials have more than [`REFRESH_BEFORE`] left (or never expire).
fn is_fresh(slot: &Option<Credentials>) -> bool {
    slot.as_ref().is_some_and(|c| {
        c.expiry()
            .is_none_or(|e| e > SystemTime::now() + REFRESH_BEFORE)
    })
}

/// The service refuses expired credentials: say so here, with the way out given by `message(<UTC time>)`, and send nothing.
fn refuse_expired(
    c: &Credentials,
    message: impl FnOnce(&str) -> String,
) -> Result<(), TransportError> {
    match c.expiry().filter(|e| *e <= SystemTime::now()) {
        Some(expiry) => Err(TransportError::Credentials(message(&utc_text(expiry)))),
        None => Ok(()),
    }
}

/// The text of a failed profile provider; adds [`PROCESS_OUTPUT_HINT`] when aws-config could not parse what a `credential_process` printed.
fn credentials_failure(chain: String) -> String {
    if chain.contains("could not parse response") {
        format!("{chain}. {PROCESS_OUTPUT_HINT}")
    } else {
        chain
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` of a time in UTC (the inverse of `doctor::parse_utc`; a time before 1970 reads as 1970).
fn utc_text(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Days since 1970-01-01 to a civil date (H. Hinnant's days_from_civil, run backwards).
    let z = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

/// An error and its sources on one line.
pub(crate) fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(cause) = src {
        let c = cause.to_string();
        if !s.contains(&c) {
            s.push_str(": ");
            s.push_str(&c);
        }
        src = cause.source();
    }
    s
}
