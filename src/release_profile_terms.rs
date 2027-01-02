//! Bounded pure term matching for release restrictions; applicability belongs to the caller.
//!
//! Prepare/evaluate before opening a DB writer. Inside the writer, validate current
//! inputs and use OperationEvidence for batches; a cache miss is never a negative result.
//! Dialect limits are explicit errors. This adapter does not claim full .NET/culture
//! equivalence: duplicate/numbered captures, balancing groups, class subtraction,
//! ambiguous octal escapes, Unicode block names and unsupported engine constructs
//! remain unsupported. Unicode case/class behavior follows the native engine and is
//! not evidence of deployment-specific .NET culture equivalence.
pub(crate) mod dialect;

use crate::api::MediaDomain;
use fancy_regex::{Expr, Regex, RegexBuilder};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

pub const MAX_PROFILES: usize = 1024;
pub const MAX_TERMS_PER_LIST: usize = 200;
pub const MAX_TERM_BYTES: usize = 2048;
pub const MAX_TOTAL_TERMS: usize = 4096;
pub const MAX_TOTAL_TERM_BYTES: usize = 1024 * 1024;
pub const MAX_TITLE_BYTES: usize = 4096;
const SEMANTIC_VERSION: u32 = 3;
const WORKER_SLOTS: usize = 2;
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const ADMISSION_WAIT: Duration = Duration::from_secs(1);
const WORK_DEADLINE: Duration = Duration::from_secs(9);
const MAX_AST_DEPTH: usize = 64;
const MAX_REPEAT: usize = 4096;
const MAX_TERM_AST_WORK: usize = 262_144;
const MAX_CATALOG_AST_WORK: usize = 1_048_576;
const MAX_BACKTRACKS: usize = 100_000;
const DELEGATE_BYTES: usize = 262_144; // Unicode category automata can exceed 64 KiB.
const CACHE_ENTRIES: usize = 128;
const CACHE_BYTES: usize = 8 * 1024 * 1024;

type Digest = [u8; 32];
pub type Result<T> = std::result::Result<T, TermError>;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermError {
    InvalidSyntax,
    UnsupportedDialect,
    LimitExceeded,
    Busy,
    Timeout,
    WorkerFailed,
    StateChanged,
}
impl TermError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidSyntax => "release_term_invalid_syntax",
            Self::UnsupportedDialect => "release_term_unsupported_dialect",
            Self::LimitExceeded => "release_term_limit_exceeded",
            Self::Busy => "release_term_busy",
            Self::Timeout => "release_term_timeout",
            Self::WorkerFailed => "release_term_worker_failed",
            Self::StateChanged => "release_term_state_changed",
        }
    }
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::Busy | Self::Timeout | Self::WorkerFailed | Self::StateChanged
        )
    }
}
/// The list of a profile that holds a term.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(rename = "ReleaseProfileTermList")]
pub enum TermList {
    Required,
    Ignored,
}
/// Where a refused term is, counted from zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermPlace {
    pub profile: usize,
    pub list: TermList,
    pub index: usize,
}
/// Why preparation failed, and at which term when one term is to blame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub error: TermError,
    pub place: Option<TermPlace>,
}
impl From<TermError> for Refusal {
    fn from(error: TermError) -> Self {
        Self { error, place: None }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileTerms {
    pub required: Vec<String>,
    pub ignored: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileMatches {
    pub required: Vec<usize>,
    pub ignored: Vec<usize>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TermMatches {
    pub profiles: Vec<ProfileMatches>,
}
#[derive(Clone)]
pub struct PreparedTerms {
    inner: Arc<Prepared>,
}
struct Prepared {
    digest: Digest,
    profiles: Vec<ProfileTerms>,
    compiled: Vec<CompiledProfile>,
}
struct CompiledProfile {
    required: Vec<Matcher>,
    ignored: Vec<Matcher>,
}
enum Matcher {
    Literal(String),
    Regex(Regex),
}
impl PreparedTerms {
    pub fn digest(&self) -> Digest {
        self.inner.digest
    }
    pub fn profiles(&self) -> &[ProfileTerms] {
        &self.inner.profiles
    }
}
// Debug must not expose private user terms or compiled patterns.
impl std::fmt::Debug for PreparedTerms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedTerms")
            .field("profiles", &self.inner.profiles.len())
            .finish_non_exhaustive()
    }
}
fn digest_terms(media: MediaDomain, profiles: &[ProfileTerms]) -> Result<Digest> {
    if profiles.len() > MAX_PROFILES {
        return Err(TermError::LimitExceeded);
    }
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(b"hrrdarr.release-terms\0");
    hash.update(&SEMANTIC_VERSION.to_le_bytes());
    hash.update(&[match media {
        MediaDomain::Tv => 0,
        MediaDomain::Movies => 1,
    }]);
    hash.update(&(profiles.len() as u64).to_le_bytes());
    let mut count = 0usize;
    let mut bytes = 0usize;
    for profile in profiles {
        for list in [&profile.required, &profile.ignored] {
            if list.len() > MAX_TERMS_PER_LIST {
                return Err(TermError::LimitExceeded);
            }
            hash.update(&(list.len() as u64).to_le_bytes());
            for term in list {
                count = count.checked_add(1).ok_or(TermError::LimitExceeded)?;
                bytes = bytes
                    .checked_add(term.len())
                    .ok_or(TermError::LimitExceeded)?;
                if term.len() > MAX_TERM_BYTES
                    || count > MAX_TOTAL_TERMS
                    || bytes > MAX_TOTAL_TERM_BYTES
                {
                    return Err(TermError::LimitExceeded);
                }
                if term.trim().is_empty() {
                    return Err(TermError::InvalidSyntax);
                }
                hash.update(&(term.len() as u64).to_le_bytes());
                hash.update(term.as_bytes());
            }
        }
    }
    hash.finish()
        .as_ref()
        .try_into()
        .map_err(|_| TermError::WorkerFailed)
}
fn title_digest(title: &str) -> Result<Digest> {
    if title.len() > MAX_TITLE_BYTES {
        return Err(TermError::LimitExceeded);
    }
    ring::digest::digest(&ring::digest::SHA256, title.as_bytes())
        .as_ref()
        .try_into()
        .map_err(|_| TermError::WorkerFailed)
}
static CPU: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
async fn bounded<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    bounded_with_timeout(work, CALL_TIMEOUT).await
}
async fn bounded_with_timeout<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
    timeout: Duration,
) -> Result<T> {
    let slots = CPU
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(WORKER_SLOTS)))
        .clone();
    // Matches take milliseconds, so a full house is usually about to clear. Refusing at once
    // made the caller repeat its indexer requests; a stalled matcher still ends in Busy.
    let permit = tokio::time::timeout(ADMISSION_WAIT, slots.acquire_owned())
        .await
        .map_err(|_| TermError::Busy)?
        .map_err(|_| TermError::Busy)?;
    // spawn_blocking cannot be stopped once running. If the caller is cancelled or
    // its deadline expires, at most WORKER_SLOTS bounded closures may finish in
    // the background. Each retains its permit until actual completion; no cache
    // mutation is performed by a detached closure and no extra worker is admitted.
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    });
    tokio::time::timeout(timeout, task)
        .await
        .map_err(|_| TermError::Timeout)?
        .map_err(|_| TermError::WorkerFailed)?
}
fn deadline(started: Instant) -> Result<()> {
    if started.elapsed() >= WORK_DEADLINE {
        Err(TermError::Timeout)
    } else {
        Ok(())
    }
}
fn lower_literal(value: &str) -> String {
    // Per-scalar simple lowering avoids context-sensitive final sigma and expanding
    // normalization. No title-wide Unicode normalization or regex case option is applied.
    value
        .chars()
        .map(|c| {
            let mut lowered = c.to_lowercase();
            let first = lowered.next().unwrap_or(c);
            if lowered.next().is_none() { first } else { c }
        })
        .collect()
}
fn compile(pattern: &str, total_work: &mut usize) -> Result<Regex> {
    let tree = Expr::parse_tree(pattern).map_err(engine_error)?;
    let mut stack = vec![(&tree.expr, 1usize, 0usize)];
    let mut term_work = 0usize;
    while let Some((expr, multiplier, depth)) = stack.pop() {
        term_work = term_work
            .checked_add(multiplier)
            .ok_or(TermError::LimitExceeded)?;
        *total_work = total_work
            .checked_add(multiplier)
            .ok_or(TermError::LimitExceeded)?;
        if depth > MAX_AST_DEPTH
            || term_work > MAX_TERM_AST_WORK
            || *total_work > MAX_CATALOG_AST_WORK
        {
            return Err(TermError::LimitExceeded);
        }
        let factor = match expr {
            Expr::Repeat { lo, hi, .. } => {
                if *lo > MAX_REPEAT || (*hi != usize::MAX && *hi > MAX_REPEAT) {
                    return Err(TermError::LimitExceeded);
                }
                if *hi == usize::MAX {
                    MAX_TITLE_BYTES + 1
                } else {
                    *hi
                }
            }
            Expr::Absent(_)
            | Expr::SubroutineCall(_)
            | Expr::BackrefWithRelativeRecursionLevel { .. } => {
                return Err(TermError::UnsupportedDialect);
            }
            _ => 1,
        };
        for child in expr.children_iter() {
            stack.push((
                child,
                multiplier
                    .checked_mul(factor)
                    .ok_or(TermError::LimitExceeded)?,
                depth + 1,
            ));
        }
    }
    RegexBuilder::new(pattern)
        .backtrack_limit(MAX_BACKTRACKS)
        .delegate_size_limit(DELEGATE_BYTES)
        .delegate_dfa_size_limit(DELEGATE_BYTES)
        .build()
        .map_err(engine_error)
}
fn engine_error(error: fancy_regex::Error) -> TermError {
    match error {
        fancy_regex::Error::RuntimeError(_) => TermError::Timeout,
        fancy_regex::Error::ParseError(_, fancy_regex::ParseError::RecursionExceeded) => {
            TermError::LimitExceeded
        }
        fancy_regex::Error::CompileError(error) => match *error {
            fancy_regex::CompileError::InnerError(error) if error.size_limit().is_some() => {
                TermError::LimitExceeded
            }
            fancy_regex::CompileError::LookBehindNotConst
            | fancy_regex::CompileError::VariableLookBehindRequiresFeature
            | fancy_regex::CompileError::FeatureNotYetSupported(_) => TermError::UnsupportedDialect,
            _ => TermError::InvalidSyntax,
        },
        _ => TermError::InvalidSyntax,
    }
}
fn prepare(
    media: MediaDomain,
    profiles: Vec<ProfileTerms>,
) -> std::result::Result<PreparedTerms, Refusal> {
    let digest = digest_terms(media, &profiles)?;
    let started = Instant::now();
    let mut total_work = 0;
    let mut matcher = |term: &str| -> Result<Matcher> {
        deadline(started)?;
        match dialect::recognize(term) {
            dialect::Term::Literal(value) => Ok(Matcher::Literal(lower_literal(value))),
            dialect::Term::Regex { pattern, flags } => {
                let normalized = dialect::normalize(pattern, flags)?;
                compile(&normalized, &mut total_work).map(Matcher::Regex)
            }
        }
    };
    let mut matchers = |profile: usize, list: TermList, terms: &[String]| {
        terms
            .iter()
            .enumerate()
            .map(|(index, term)| {
                matcher(term).map_err(|error| Refusal {
                    error,
                    // A busy or slow worker says nothing about the term it was at.
                    place: (!error.retryable()).then_some(TermPlace {
                        profile,
                        list,
                        index,
                    }),
                })
            })
            .collect::<std::result::Result<Vec<_>, _>>()
    };
    let compiled = profiles
        .iter()
        .enumerate()
        .map(|(i, p)| {
            Ok(CompiledProfile {
                required: matchers(i, TermList::Required, &p.required)?,
                ignored: matchers(i, TermList::Ignored, &p.ignored)?,
            })
        })
        .collect::<std::result::Result<Vec<_>, Refusal>>()?;
    deadline(started)?;
    Ok(PreparedTerms {
        inner: Arc::new(Prepared {
            digest,
            profiles,
            compiled,
        }),
    })
}
pub async fn prepare_terms(
    media: MediaDomain,
    profiles: Vec<ProfileTerms>,
) -> Result<PreparedTerms> {
    prepare_terms_located(media, profiles)
        .await
        .map_err(|refusal| refusal.error)
}
/// [`prepare_terms`], also naming the refused term.
pub async fn prepare_terms_located(
    media: MediaDomain,
    profiles: Vec<ProfileTerms>,
) -> std::result::Result<PreparedTerms, Refusal> {
    digest_terms(media, &profiles)?;
    bounded(move || Ok(prepare(media, profiles))).await?
}
pub fn validate_prepared(
    prepared: &PreparedTerms,
    media: MediaDomain,
    current: &[ProfileTerms],
) -> Result<()> {
    if digest_terms(media, current)? == prepared.digest() {
        Ok(())
    } else {
        Err(TermError::StateChanged)
    }
}
fn evaluate(prepared: &PreparedTerms, title: &str) -> Result<TermMatches> {
    title_digest(title)?;
    let started = Instant::now();
    let literal = lower_literal(title);
    let list = |matchers: &[Matcher]| -> Result<Vec<usize>> {
        let mut matches = Vec::new();
        for (i, matcher) in matchers.iter().enumerate() {
            deadline(started)?;
            let matched = match matcher {
                Matcher::Literal(term) => literal.contains(term),
                Matcher::Regex(regex) => regex.is_match(title).map_err(engine_error)?,
            };
            if matched {
                matches.push(i);
            }
        }
        Ok(matches)
    };
    let profiles = prepared
        .inner
        .compiled
        .iter()
        .map(|p| {
            Ok(ProfileMatches {
                required: list(&p.required)?,
                ignored: list(&p.ignored)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    deadline(started)?;
    Ok(TermMatches { profiles })
}
/// One search publication or RSS cohort may outlive global-cache eviction. This
/// owner retains complete results only, never compiled patterns or private titles.
/// Drop it when the operation finishes; it does not pin anything in global state.
/// Callers must also bound the number of concurrent operations.
pub struct OperationEvidence {
    entries: Vec<Cached>,
    bytes: usize,
}
/// Supports the largest current cohort without reducing search/RSS page sizes.
pub const MAX_OPERATION_ENTRIES: usize = 1024;
/// Covers 1024 maximum-shape results (1024 profile headers + 4096 match indices
/// each), including allocated vector capacities. Independent of the global cache.
pub const MAX_OPERATION_BYTES: usize = 128 * 1024 * 1024;
impl Default for OperationEvidence {
    fn default() -> Self {
        let entries = Vec::with_capacity(MAX_OPERATION_ENTRIES);
        let bytes =
            std::mem::size_of::<Self>() + entries.capacity() * std::mem::size_of::<Cached>();
        Self { entries, bytes }
    }
}
impl OperationEvidence {
    /// Pure, bounded identity verification for a fresh transactional catalog.
    /// Missing/changed inputs are StateChanged, never an empty match result.
    pub fn validated(
        &self,
        media: MediaDomain,
        current: &[ProfileTerms],
        title: &str,
    ) -> Result<&TermMatches> {
        self.find(digest_terms(media, current)?, title_digest(title)?)
            .ok_or(TermError::StateChanged)
    }
    fn find(&self, terms: Digest, title: Digest) -> Option<&TermMatches> {
        self.entries
            .iter()
            .find(|e| e.terms == terms && e.title == title)
            .map(|e| &e.matches)
    }
    /// Evaluate outside the writer, preferably reusing one prepared catalog for
    /// many titles. A cancelled/failed await never publishes partial evidence.
    pub async fn evaluate(&mut self, prepared: &PreparedTerms, title: &str) -> Result<()> {
        let key = title_digest(title)?;
        self.record(prepared.digest(), key, evaluate_terms(prepared, title))
            .await
    }
    /// Convenience for callers without an existing prepared catalog. Exact owner
    /// and global hits avoid compilation; repeated new titles should use evaluate
    /// with a shared PreparedTerms instead of recompiling the same catalog.
    pub async fn evaluate_current(
        &mut self,
        media: MediaDomain,
        current: Vec<ProfileTerms>,
        title: &str,
    ) -> Result<()> {
        let terms = digest_terms(media, &current)?;
        let key = title_digest(title)?;
        self.record(terms, key, async {
            match read_cache(terms, key) {
                Ok(matches) => Ok(matches),
                Err(TermError::StateChanged) => {
                    let prepared = prepare_terms(media, current).await?;
                    evaluate_terms(&prepared, title).await
                }
                Err(error) => Err(error),
            }
        })
        .await
    }
    async fn record(
        &mut self,
        terms: Digest,
        title: Digest,
        work: impl std::future::Future<Output = Result<TermMatches>>,
    ) -> Result<()> {
        if self.find(terms, title).is_some() {
            return Ok(());
        }
        // A changed input may exceed a full prewarmed cohort. Retry with a fresh
        // owner; malformed catalog/title limits are still LimitExceeded upstream.
        if self.entries.len() >= MAX_OPERATION_ENTRIES {
            return Err(TermError::StateChanged);
        }
        let matches = work.await?;
        let heap = matches_heap_bytes(&matches);
        let bytes = self
            .bytes
            .checked_add(heap)
            .ok_or(TermError::StateChanged)?;
        if bytes > MAX_OPERATION_BYTES {
            return Err(TermError::StateChanged);
        }
        // No await after publication starts: cancellation cannot leave half an entry.
        self.entries.push(Cached {
            terms,
            title,
            matches,
            bytes: heap,
        });
        self.bytes = bytes;
        Ok(())
    }
}
// Do not reveal user terms, titles, or result contents in diagnostics.
impl std::fmt::Debug for OperationEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperationEvidence")
            .field("entries", &self.entries.len())
            .field("bytes", &self.bytes)
            .finish()
    }
}
fn matches_heap_bytes(matches: &TermMatches) -> usize {
    matches.profiles.capacity() * std::mem::size_of::<ProfileMatches>()
        + matches
            .profiles
            .iter()
            .map(|p| (p.required.capacity() + p.ignored.capacity()) * std::mem::size_of::<usize>())
            .sum::<usize>()
}
struct Cached {
    terms: Digest,
    title: Digest,
    matches: TermMatches,
    bytes: usize,
}
#[derive(Default)]
struct Cache {
    entries: VecDeque<Cached>,
    bytes: usize,
}
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
fn read_cache(terms: Digest, title: Digest) -> Result<TermMatches> {
    CACHE
        .get_or_init(|| Mutex::new(Cache::default()))
        .lock()
        .map_err(|_| TermError::WorkerFailed)?
        .entries
        .iter()
        .find(|entry| entry.terms == terms && entry.title == title)
        .map(|entry| entry.matches.clone())
        .ok_or(TermError::StateChanged)
}
fn write_cache(terms: Digest, title: Digest, matches: TermMatches) -> Result<()> {
    let bytes = std::mem::size_of::<Cached>() + matches_heap_bytes(&matches);
    if bytes > CACHE_BYTES {
        return Err(TermError::LimitExceeded);
    }
    let mut cache = CACHE
        .get_or_init(|| Mutex::new(Cache::default()))
        .lock()
        .map_err(|_| TermError::WorkerFailed)?;
    if let Some(index) = cache
        .entries
        .iter()
        .position(|e| e.terms == terms && e.title == title)
    {
        let old = cache.entries.remove(index).ok_or(TermError::WorkerFailed)?;
        cache.bytes -= old.bytes;
    }
    while cache.entries.len() >= CACHE_ENTRIES || cache.bytes + bytes > CACHE_BYTES {
        let old = cache.entries.pop_front().ok_or(TermError::WorkerFailed)?;
        cache.bytes -= old.bytes;
    }
    cache.bytes += bytes;
    cache.entries.push_back(Cached {
        terms,
        title,
        matches,
        bytes,
    });
    Ok(())
}
pub async fn evaluate_terms(prepared: &PreparedTerms, title: &str) -> Result<TermMatches> {
    let key = title_digest(title)?;
    match read_cache(prepared.digest(), key) {
        Ok(matches) => return Ok(matches),
        Err(TermError::StateChanged) => {}
        Err(error) => return Err(error),
    }
    let owned = prepared.clone();
    let title = title.to_owned();
    let matches = bounded(move || evaluate(&owned, &title)).await?;
    // Publish complete results only after successful worker join. Unknown/partial
    // results are never cached, including when a caller cancels the await.
    write_cache(prepared.digest(), key, matches.clone())?;
    Ok(matches)
}
pub fn cached_terms(
    media: MediaDomain,
    current: &[ProfileTerms],
    title: &str,
) -> Result<TermMatches> {
    read_cache(digest_terms(media, current)?, title_digest(title)?)
}

#[cfg(test)]
#[path = "release_profile_terms/tests.rs"]
mod tests;
