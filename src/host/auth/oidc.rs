//! The operator binds one external (issuer, subject) to the installed administrator.
mod backchannel;
use super::*;
use axum::response::Redirect;
pub(super) use backchannel::logout as backchannel_logout;
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, HttpRequest, HttpResponse, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, TokenResponse,
    core::{
        CoreAuthenticationFlow, CoreClient, CoreClientAuthMethod, CoreGrantType, CoreIdToken,
        CoreProviderMetadata, CoreResponseMode, CoreResponseType,
    },
};
use url::Url;

const FLOW_COOKIE: &str = "__Host-hrrdarr_oidc";
const FLOW_SECONDS: u64 = 300;
const MAX_DOCUMENT_BYTES: usize = 512 * 1024;
const MAX_BACKCHANNEL_CONCURRENT: usize = 8;
const MAX_BACKCHANNEL_QUEUED: usize = 32;
const BACKCHANNEL_PER_CLIENT: usize = 60;
const BACKCHANNEL_WINDOW: Duration = Duration::from_secs(60);
const BACKCHANNEL_WAIT: Duration = Duration::from_secs(5);
type Client = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

#[derive(Clone)]
pub(crate) struct Config {
    pub(super) url_base: String,
    issuer: IssuerUrl,
    origin: String,
    client_id: ClientId,
    secret: ClientSecret,
    subject: String,
    /// Test-only CA root for loopback HTTPS OIDC fixtures; always `None` from environment.
    ca_cert_der: Option<Vec<u8>>,
}

pub(super) struct Provider {
    config: Config,
    pending: Mutex<VecDeque<Flow>>,
    backchannel_attempts: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    backchannel_queue: Arc<Semaphore>,
    backchannel_work: Arc<Semaphore>,
}

pub(super) struct BackchannelPermit {
    _queue: tokio::sync::OwnedSemaphorePermit,
    _work: tokio::sync::OwnedSemaphorePermit,
}

fn logout_limited() -> Response {
    host_error(
        StatusCode::TOO_MANY_REQUESTS,
        "logout_limited",
        "Try again later",
    )
}

struct Flow {
    generation: u64,
    oidc_generation: u64,
    client: Client,
    state: CsrfToken,
    browser: String,
    proof: String,
    keep: bool,
    nonce: Nonce,
    verifier: PkceCodeVerifier,
    expires: Instant,
}

fn secure(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

impl Config {
    pub(super) fn from_env() -> Result<Option<Self>, &'static str> {
        let read = super::super::environment_value;
        let fields = [
            read("HRRDARR_OIDC_ISSUER")?,
            read("HRRDARR_OIDC_ORIGIN")?,
            read("HRRDARR_OIDC_CLIENT_ID")?,
            read("HRRDARR_OIDC_CLIENT_SECRET")?,
            read("HRRDARR_OIDC_SUBJECT")?,
        ];
        // An incomplete environment is resolved against stored non-secret fields
        // before authentication is initialized. A complete environment still takes precedence.
        if fields.iter().all(Option::is_some) {
            Self::parse(fields)
        } else {
            Ok(None)
        }
    }

    pub(super) fn from_resolved(
        issuer: &str,
        origin: &str,
        client_id: &str,
        subject: &str,
    ) -> Result<Option<Self>, &'static str> {
        let non_empty = |v: &str| (!v.is_empty()).then(|| v.to_owned());
        let secret = super::super::environment_value("HRRDARR_OIDC_CLIENT_SECRET")?;
        Self::parse([
            non_empty(issuer),
            non_empty(origin),
            non_empty(client_id),
            secret,
            non_empty(subject),
        ])
    }
    fn parse(values: [Option<String>; 5]) -> Result<Option<Self>, &'static str> {
        const INVALID: &str = "invalid_oidc_configuration";
        if values.iter().all(Option::is_none) {
            return Ok(None);
        }
        if values
            .iter()
            .flatten()
            .any(|v| v.trim().is_empty() || v.len() > 4096 || v.chars().any(char::is_control))
        {
            return Err(INVALID);
        }
        let [
            Some(issuer),
            Some(origin),
            Some(id),
            Some(secret),
            Some(subject),
        ] = values
        else {
            return Err(INVALID);
        };
        let issuer = IssuerUrl::new(issuer).map_err(|_| INVALID)?;
        let base = Url::parse(&origin).map_err(|_| INVALID)?;
        if !secure(issuer.url())
            || issuer.url().query().is_some()
            || !secure(&base)
            || base.origin().ascii_serialization() != origin
        {
            return Err(INVALID);
        }
        Ok(Some(Self {
            url_base: String::new(),
            issuer,
            origin,
            client_id: ClientId::new(id),
            secret: ClientSecret::new(secret),
            subject,
            ca_cert_der: None,
        }))
    }

    #[doc(hidden)]
    pub(crate) fn for_test(
        issuer: &str,
        origin: &str,
        client_id: &str,
        secret: &str,
        subject: &str,
        ca_cert_der: Vec<u8>,
    ) -> Result<Self, &'static str> {
        let mut parsed = Self::parse([
            Some(issuer.into()),
            Some(origin.into()),
            Some(client_id.into()),
            Some(secret.into()),
            Some(subject.into()),
        ])?
        .ok_or("invalid_oidc_configuration")?;
        parsed.ca_cert_der = Some(ca_cert_der);
        Ok(parsed)
    }
}

impl Provider {
    pub(super) fn new(config: Config) -> Self {
        Self {
            config,
            pending: Mutex::default(),
            backchannel_attempts: Mutex::default(),
            backchannel_queue: Arc::new(Semaphore::new(MAX_BACKCHANNEL_QUEUED)),
            backchannel_work: Arc::new(Semaphore::new(MAX_BACKCHANNEL_CONCURRENT)),
        }
    }

    pub(super) fn issuer_str(&self) -> &str {
        self.config.issuer.as_str()
    }

    pub(super) fn origin_str(&self) -> &str {
        self.config.origin.as_str()
    }

    pub(super) fn client_id_str(&self) -> &str {
        self.config.client_id.as_str()
    }

    pub(super) fn has_subject(&self) -> bool {
        !self.config.subject.is_empty()
    }

    pub(super) fn has_secret(&self) -> bool {
        !self.config.secret.secret().is_empty()
    }

    pub(super) fn subject_str(&self) -> &str {
        &self.config.subject
    }

    /// Dedicated per-client delivery budget and bounded work queue for back-channel logout,
    /// isolated from password-hashing permits and sign-in attempt windows.
    pub(super) async fn begin_backchannel(
        &self,
        ctx: &EffectiveRequestContext,
    ) -> Result<BackchannelPermit, Response> {
        let client = attempt_client(ctx);
        let now = Instant::now();
        let mut attempts = self.backchannel_attempts.lock().await;
        attempts.retain(|_, window| {
            window.retain(|when| now.duration_since(*when) < BACKCHANNEL_WINDOW);
            !window.is_empty()
        });
        if !attempts.contains_key(&client)
            && attempts.len() >= MAX_ATTEMPT_CLIENTS
            && let Some(stalest) = attempts
                .iter()
                .min_by_key(|(_, window)| window.back().copied())
                .map(|(client, _)| *client)
        {
            attempts.remove(&stalest);
        }
        let window = attempts.entry(client).or_default();
        if window.len() >= BACKCHANNEL_PER_CLIENT {
            return Err(logout_limited());
        }
        window.push_back(now);
        drop(attempts);
        let queue = self
            .backchannel_queue
            .clone()
            .try_acquire_owned()
            .map_err(|_| logout_limited())?;
        let work = tokio::time::timeout(
            BACKCHANNEL_WAIT,
            self.backchannel_work.clone().acquire_owned(),
        )
        .await
        .map_err(|_| logout_limited())?
        .map_err(|_| unavailable())?;
        Ok(BackchannelPermit {
            _queue: queue,
            _work: work,
        })
    }

    pub(super) async fn discover(&self) -> Result<CoreProviderMetadata, Response> {
        let ca = self.config.ca_cert_der.clone();
        CoreProviderMetadata::discover_async(self.config.issuer.clone(), &move |req| {
            Self::send_with_ca(req, ca.clone())
        })
        .await
        .map_err(|_| unavailable())
    }

    pub(super) async fn healthy(&self) -> bool {
        self.discover()
            .await
            .and_then(|metadata| self.client(metadata))
            .is_ok()
    }

    pub(super) async fn clear(&self) {
        self.pending.lock().await.clear();
    }

    async fn send_with_ca(
        request: HttpRequest,
        ca_cert_der: Option<Vec<u8>>,
    ) -> io::Result<HttpResponse> {
        // OIDC configuration is parsed before stored host preferences are loaded.
        static HTTP: std::sync::LazyLock<Result<reqwest::Client, reqwest::Error>> =
            std::sync::LazyLock::new(|| {
                crate::proxy::builder()
                    .https_only(true)
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(10))
                    .build()
            });
        let owned;
        let http = if let Some(der) = ca_cert_der {
            let cert = reqwest::Certificate::from_der(&der).map_err(io::Error::other)?;
            owned = reqwest::Client::builder()
                .no_proxy()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .tls_certs_only([cert])
                .build()
                .map_err(io::Error::other)?;
            &owned
        } else {
            HTTP.as_ref()
                .map_err(|_| io::Error::other("invalid_oidc_configuration"))?
        };
        let (parts, body) = request.into_parts();
        let url = Url::parse(&parts.uri.to_string()).map_err(io::Error::other)?;
        if !secure(&url) {
            return Err(io::Error::other("invalid issuer endpoint"));
        }
        let mut res = http
            .request(parts.method, url)
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(io::Error::other)?;
        let mut output = axum::http::Response::builder().status(res.status());
        if let Some(content) = res.headers().get("content-type") {
            output = output.header("content-type", content);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(io::Error::other)? {
            if chunk.len() > MAX_DOCUMENT_BYTES - bytes.len() {
                return Err(io::Error::other("issuer document too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        output.body(bytes).map_err(io::Error::other)
    }

    /// A digest of who may sign in: another issuer, client or subject is another identity.
    pub(super) fn identity(&self) -> String {
        let Config {
            issuer,
            client_id,
            subject,
            ..
        } = &self.config;
        let parts = [issuer.as_str(), client_id.as_str(), subject.as_str()];
        sha256_hex(
            serde_json::json!(["hrrdarr:external-identity:v1", parts])
                .to_string()
                .as_bytes(),
        )
    }
    pub(super) fn accepts(&self, ctx: &EffectiveRequestContext) -> bool {
        ctx.authority
            .as_ref()
            .is_some_and(|host| super::super::same_origin(&self.config.origin, &ctx.scheme, host))
    }
    fn client(&self, metadata: CoreProviderMetadata) -> Result<Client, Response> {
        let supports_code = metadata
            .response_types_supported()
            .iter()
            .any(|types| types.as_slice() == [CoreResponseType::Code]);
        if metadata.issuer() != &self.config.issuer
            || !supports_code
            || metadata
                .scopes_supported()
                .is_some_and(|scopes| !scopes.iter().any(|s| s.as_str() == "openid"))
            || metadata
                .response_modes_supported()
                .is_some_and(|modes| !modes.contains(&CoreResponseMode::Query))
            || metadata
                .grant_types_supported()
                .is_some_and(|grants| !grants.contains(&CoreGrantType::AuthorizationCode))
            || metadata
                .token_endpoint_auth_methods_supported()
                .is_some_and(|methods| !methods.contains(&CoreClientAuthMethod::ClientSecretBasic))
            || !secure(metadata.authorization_endpoint().url())
            || !metadata
                .token_endpoint()
                .is_some_and(|url| secure(url.url()))
        {
            return Err(unavailable());
        }
        let callback = RedirectUrl::new(format!(
            "{}{}/api/v1/auth/oidc/callback",
            self.config.origin, self.config.url_base
        ))
        .map_err(|_| unavailable())?;
        Ok(CoreClient::from_provider_metadata(
            metadata,
            self.config.client_id.clone(),
            Some(self.config.secret.clone()),
        )
        .set_redirect_uri(callback))
    }
    async fn authorize(
        &self,
        metadata: CoreProviderMetadata,
        generation: u64,
        oidc_generation: u64,
        keep: bool,
    ) -> Result<Response, Response> {
        let client = self.client(metadata)?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .url();
        let browser = token();
        // The same-origin client stores this proof before leaving the tab.
        // Keep it independent of the provider's state, nonce and PKCE challenge.
        let proof = token();
        let cookie = format!(
            "{FLOW_COOKIE}={browser}; Path=/; Max-Age={FLOW_SECONDS}; HttpOnly; Secure; SameSite=Lax"
        );
        let mut pending = self.pending.lock().await;
        while pending.len() >= MAX_SESSIONS {
            pending.pop_front();
        }
        pending.push_back(Flow {
            generation,
            oidc_generation,
            client,
            state,
            nonce,
            verifier,
            browser,
            proof: proof.clone(),
            keep,
            expires: Instant::now() + Duration::from_secs(FLOW_SECONDS),
        });
        Ok((
            [(SET_COOKIE, cookie)],
            Json(OidcStart {
                authorization_url: url.into(),
                csrf_token: proof,
            }),
        )
            .into_response())
    }

    fn verify(
        &self,
        client: &Client,
        nonce: &Nonce,
        token: &CoreIdToken,
    ) -> Result<Option<String>, Response> {
        let claims = token
            .claims(&client.id_token_verifier(), nonce)
            .map_err(|_| denied())?;
        if claims.subject().as_str() != self.config.subject
            || claims
                .authorized_party()
                .is_some_and(|id| id != &self.config.client_id)
            || (claims.audiences().len() > 1 && claims.authorized_party().is_none())
        {
            return Err(denied());
        }
        Ok(extract_verified_sid(&token.to_string()))
    }
    async fn exchange<F>(
        &self,
        flow: Flow,
        code: String,
        send: impl Fn(HttpRequest) -> F,
    ) -> Result<(u64, u64, String, bool, Option<String>), Response>
    where
        F: Future<Output = io::Result<HttpResponse>>,
    {
        let response = flow
            .client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|_| unavailable())?
            .set_pkce_verifier(flow.verifier)
            .request_async(&send)
            .await
            .map_err(|_| denied())?;
        let sid = self.verify(
            &flow.client,
            &flow.nonce,
            response.id_token().ok_or_else(denied)?,
        )?;
        if flow.expires <= Instant::now() {
            return Err(denied());
        }
        Ok((
            flow.generation,
            flow.oidc_generation,
            flow.proof,
            flow.keep,
            sid,
        ))
    }

    async fn take(&self, headers: &HeaderMap, state: &str) -> Option<Flow> {
        let browser = unique_cookie(headers, FLOW_COOKIE)?;
        let mut pending = self.pending.lock().await;
        pending.retain(|v| v.expires > Instant::now());
        let pos = pending.iter().position(|v| {
            bool::from(v.state.secret().as_bytes().ct_eq(state.as_bytes()))
                && bool::from(v.browser.as_bytes().ct_eq(browser.as_bytes()))
        })?;
        pending.remove(pos)
    }
}

async fn owner(auth: &Auth) -> Result<String, Response> {
    let c = auth.0.db.connect().await.map_err(|_| unavailable())?;
    c.query(
        "SELECT username FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL",
        (),
    )
    .await
    .map_err(|_| unavailable())?
    .next()
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(denied)?
    .get(0)
    .map_err(|_| unavailable())
}

pub(super) async fn start(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    Query(Keep { keep }): Query<Keep>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if auth.0.method == AuthMethod::External {
        return Err(forbidden());
    }
    let provider = auth.0.oidc.as_ref().ok_or_else(forbidden)?;
    if !provider.accepts(&ctx)
        || headers.get(ORIGIN).and_then(|v| v.to_str().ok()) != Some(&provider.config.origin)
    {
        return Err(forbidden());
    }
    let _permit = auth.begin(&ctx).await?;
    let generation = *auth.0.credentials.read().await;
    let oidc_generation = auth.oidc_logout_generation();
    owner(&auth).await?;
    let metadata = provider.discover().await?;
    provider
        .authorize(metadata, generation, oidc_generation, keep)
        .await
}

#[derive(Deserialize)]
pub(super) struct Callback {
    state: String,
    code: String,
    error: Option<String>,
    iss: Option<String>,
}

pub(super) async fn callback(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    headers: HeaderMap,
    query: Result<Query<Callback>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Response> {
    if auth.0.method == AuthMethod::External {
        return Err(forbidden());
    }
    let provider = auth.0.oidc.as_ref().ok_or_else(forbidden)?;
    if !provider.accepts(&ctx) {
        return Err(forbidden());
    }
    // This is a browser navigation. Never reflect callback parameters or provider errors.
    let mut redirect = complete(&auth, provider, &ctx, &headers, query)
        .await
        .unwrap_or_else(|_| {
            Redirect::to(&format!("{}/?signin=oidc-failed", provider.config.url_base))
                .into_response()
        });
    redirect.headers_mut().insert(
        "referrer-policy",
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    Ok(redirect)
}

async fn complete(
    auth: &Auth,
    provider: &Provider,
    ctx: &EffectiveRequestContext,
    headers: &HeaderMap,
    query: Result<Query<Callback>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Response> {
    let Query(input) = query.map_err(|_| denied())?;
    if input.error.is_some()
        || input
            .iss
            .as_ref()
            .is_some_and(|v| v != provider.config.issuer.as_str())
        || input.code.is_empty()
        || input.code.len() > 4096
    {
        return Err(forbidden());
    }
    let flow = provider
        .take(headers, &input.state)
        .await
        .ok_or_else(denied)?;
    let _permit = auth
        .0
        .hashing
        .clone()
        .try_acquire_owned()
        .map_err(|_| limited())?;
    let ca = provider.config.ca_cert_der.clone();
    let (issued_for, oidc_generation, proof, keep, sid) = provider
        .exchange(flow, input.code, move |req| {
            Provider::send_with_ca(req, ca.clone())
        })
        .await?;
    let generation = auth.0.credentials.read().await;
    if *generation != issued_for {
        return Err(denied());
    }
    let grant = Grant {
        name: owner(auth).await?,
        proof,
        keep,
        external: true,
        sid,
        oidc_generation: Some(oidc_generation),
    };
    let mut session = auth.issue(grant, ctx).await?;
    let mut redirect = Redirect::to(&format!("{}/", provider.config.url_base)).into_response();
    redirect.headers_mut().insert(
        SET_COOKIE,
        session
            .headers_mut()
            .remove(SET_COOKIE)
            .ok_or_else(unavailable)?,
    );
    redirect.headers_mut().append(
        SET_COOKIE,
        axum::http::HeaderValue::from_static(
            "__Host-hrrdarr_oidc=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax",
        ),
    );
    Ok(redirect)
}

fn extract_verified_sid(jwt: &str) -> Option<String> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
    let payload = jwt.split('.').nth(1)?;
    let bytes = B64.decode(payload).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let sid = value.get("sid")?.as_str()?;
    (!sid.is_empty() && sid.len() <= 512 && !sid.chars().any(char::is_control))
        .then(|| sid.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    fn config() -> [Option<String>; 5] {
        [
            "https://issuer.test",
            "https://library.test",
            "test-client",
            &token(),
            "operator",
        ]
        .map(|s| Some(s.into()))
    }
    #[test]
    fn incomplete_or_insecure_provider_is_never_enabled() {
        assert!(Config::parse(Default::default()).unwrap().is_none());
        for (i, value) in [
            (0, "http://issuer.test"),
            (1, "https://library.test/sub"),
            (2, ""),
            (3, " "),
            (4, ""),
        ] {
            let mut settings = config();
            settings[i] = Some(value.into());
            assert!(Config::parse(settings).is_err());
        }
        let mut settings = config();
        settings[4] = None;
        assert!(Config::parse(settings).is_err());
    }
    fn metadata() -> serde_json::Value {
        json!({
            "issuer":"https://issuer.test","authorization_endpoint":"https://issuer.test/auth",
            "token_endpoint":"https://issuer.test/token","jwks_uri":"https://issuer.test/keys",
            "response_types_supported":["code"],"subject_types_supported":["public"],
            "id_token_signing_alg_values_supported":["EdDSA"]
        })
    }

    #[test]
    fn discovery_requires_support_for_the_configured_code_flow() {
        let provider = Provider::new(Config::parse(config()).unwrap().unwrap());
        for (field, value) in [
            ("issuer", json!("https://other.test")),
            ("token_endpoint", json!("http://issuer.test/token")),
            ("authorization_endpoint", json!("http://issuer.test/login")),
            ("response_types_supported", json!(["id_token"])),
            ("grant_types_supported", json!(["implicit"])),
            ("response_modes_supported", json!(["form_post"])),
            (
                "token_endpoint_auth_methods_supported",
                json!(["private_key_jwt"]),
            ),
            ("scopes_supported", json!(["profile"])),
        ] {
            let mut document = metadata();
            document[field] = value;
            let parsed = serde_json::from_value(document).unwrap();
            assert!(provider.client(parsed).is_err(), "{field}");
        }
    }

    /// Under a URL base the provider is told to return to the callback under that base.
    #[tokio::test]
    async fn the_callback_address_includes_the_url_base() {
        let mut config = Config::parse(config()).unwrap().unwrap();
        config.url_base = "/media/tools".into();
        let provider = Provider::new(config);
        let metadata: CoreProviderMetadata = serde_json::from_value(metadata()).unwrap();
        let keys = serde_json::from_value(json!({"keys":[]})).unwrap();
        let response = provider
            .authorize(metadata.set_jwks(keys), 1, 0, false)
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024)
            .await
            .unwrap();
        let start: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let url = Url::parse(start["authorization_url"].as_str().unwrap()).unwrap();
        let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(
            query["redirect_uri"],
            "https://library.test/media/tools/api/v1/auth/oidc/callback"
        );
    }

    #[tokio::test]
    async fn browser_bound_single_use_flow_validates_signed_identity_and_nonce() {
        let provider = Provider::new(Config::parse(config()).unwrap().unwrap());
        let key = Ed25519KeyPair::from_pkcs8(
            Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .unwrap()
                .as_ref(),
        )
        .unwrap();
        let metadata: CoreProviderMetadata = serde_json::from_value(metadata()).unwrap();
        let keys = serde_json::from_value(json!({"keys":[{
            "kty":"OKP","crv":"Ed25519","use":"sig","alg":"EdDSA","kid":"fixture",
            "x":B64.encode(key.public_key().as_ref())
        }]}))
        .unwrap();
        let response = provider
            .authorize(metadata.set_jwks(keys), 1, 0, true)
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 16 * 1024).await.unwrap();
        let start: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let proof = start["csrf_token"].as_str().unwrap();
        let url = Url::parse(start["authorization_url"].as_str().unwrap()).unwrap();
        assert!(!proof.is_empty() && !url.as_str().contains(proof));
        let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(
            query["redirect_uri"],
            "https://library.test/api/v1/auth/oidc/callback"
        );
        assert_eq!(query["code_challenge_method"], "S256");
        let mut headers = HeaderMap::new();
        let state = &query["state"];
        assert!(provider.take(&headers, state).await.is_none());
        let cookie = parts.headers[SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        headers.insert(COOKIE, cookie.parse().unwrap());
        assert!(provider.take(&headers, "wrong").await.is_none());
        let flow = provider.take(&headers, state).await.unwrap();
        assert!(provider.take(&headers, state).await.is_none());
        let now = chrono::Utc::now().timestamp();
        let signed = |subject: &str, nonce: &str, audience: &str, expires: i64| {
            let h = B64.encode(br#"{"kid":"fixture","alg":"EdDSA"}"#);
            let claims = json!({
                "iss": "https://issuer.test", "sub": subject, "aud": audience,
                "exp": expires, "iat": now, "nonce": nonce
            });
            let c = B64.encode(claims.to_string());
            let input = format!("{h}.{c}");
            let sig = B64.encode(key.sign(input.as_bytes()).as_ref());
            format!("{input}.{sig}").parse::<CoreIdToken>().unwrap()
        };
        let nonce = query["nonce"].as_str();
        let valid = |t: &CoreIdToken| provider.verify(&flow.client, &flow.nonce, t).is_ok();
        assert!(valid(&signed("operator", nonce, "test-client", now + 60)));
        assert!(!valid(&signed("other", nonce, "test-client", now + 60)));
        assert!(!valid(&signed(
            "operator",
            "other",
            "test-client",
            now + 60
        )));
        assert!(!valid(&signed("operator", nonce, "other", now + 60)));
        assert!(!valid(&signed("operator", nonce, "test-client", now - 60)));

        // Supply the token endpoint in memory. Only a signed result for the local
        // account can release the same proof returned to the initiating tab.
        let id = signed("operator", nonce, "test-client", now + 60);
        let (generation, _oidc_gen, returned, keep, _sid) = provider
            .exchange(flow, token(), |request| {
                assert_eq!(request.uri(), "https://issuer.test/token");
                assert_eq!(request.method(), axum::http::Method::POST);
                let body = std::str::from_utf8(request.body()).unwrap();
                assert!(body.contains("code_verifier=") && !body.contains(proof));
                let response = json!({
                    "access_token": token(), "token_type": "Bearer", "id_token": id.to_string()
                });
                async move {
                    Ok(axum::http::Response::builder()
                        .header("content-type", "application/json")
                        .body(response.to_string().into_bytes())
                        .unwrap())
                }
            })
            .await
            .unwrap();
        assert_eq!(generation, 1);
        assert!(returned == proof);
        assert!(keep, "the choice to stay signed in must survive the flow");
    }
}
