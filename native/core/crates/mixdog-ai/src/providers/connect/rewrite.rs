//! The HTTP adapter shared by the providers that speak another family's wire
//! through their own endpoint and credentials (`grok`, `local`, `custom`): a
//! request rewriter around an inner codec, and one attempt that adds the
//! credential header, sends once and decodes the answer with the inner codec.
//! A rejected credential gets one refreshed credential and one resend, which is
//! part of getting a request accepted; retrying is above the adapter.

use crate::providers::compat::adapter::raise_requesting;
use crate::providers::compat::adapter::shared_first_byte_gate;
use crate::providers::compat::adapter::stream_call;
use crate::providers::first_byte::FirstByteSettings;
use crate::transport::deadlines::MODEL_STREAM;
use crate::transport::model_driver::ModelDriver;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::MediaHost;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::provider::WireDecoder;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_protocol::ProviderId;

use super::stream::DecodedStream;
use crate::transport::http::HttpSend;

/// Edits the request an inner codec encodes and the wire request it produces: options, endpoint, headers, body.
pub trait Rewriter: Send + Sync {
    /// Adjusts the request before the inner codec encodes it.
    fn prepare<'a>(&self, request: &'a ModelRequest) -> std::borrow::Cow<'a, ModelRequest> {
        std::borrow::Cow::Borrowed(request)
    }

    fn rewrite(&self, wire: WireRequest, request: &ModelRequest) -> Result<WireRequest, ProviderError>;

    /// Whether this rewriter attaches fields that make the provider append to state a later request reads
    /// or start an independent asynchronous run.
    fn mutates_server_state(&self, _request: &ModelRequest) -> bool {
        false
    }
}

impl Rewriter for Arc<dyn Rewriter> {
    fn prepare<'a>(&self, request: &'a ModelRequest) -> std::borrow::Cow<'a, ModelRequest> {
        (**self).prepare(request)
    }

    fn rewrite(&self, wire: WireRequest, request: &ModelRequest) -> Result<WireRequest, ProviderError> {
        (**self).rewrite(wire, request)
    }

    fn mutates_server_state(&self, request: &ModelRequest) -> bool {
        (**self).mutates_server_state(request)
    }
}

/// An inner codec whose requests pass through a [`Rewriter`]; decoding and
/// classification are the inner codec's.
pub struct RewriteCodec<R: Rewriter> {
    inner: Arc<dyn WireCodec>,
    rewriter: R,
}

impl<R: Rewriter> RewriteCodec<R> {
    pub fn new(inner: Arc<dyn WireCodec>, rewriter: R) -> Self {
        Self { inner, rewriter }
    }

    pub fn mutates_server_state(&self, request: &ModelRequest) -> bool {
        self.rewriter.mutates_server_state(request)
    }
}

impl<R: Rewriter> WireCodec for RewriteCodec<R> {
    fn transport(&self) -> TransportKind {
        self.inner.transport()
    }
    /// A rewriter changes headers and the body's envelope, never the wire: the images travel the inner codec's branch.
    fn image_branch(&self, request: &ModelRequest) -> mixdog_image_egress::route::WireBranch {
        self.inner.image_branch(request)
    }
    fn media_host(&self, request: &ModelRequest) -> MediaHost {
        self.inner.media_host(request)
    }
    fn media_wire(&self, request: &ModelRequest) -> mixdog_core_api::domain::media_input::MediaWire {
        self.inner.media_wire(request)
    }

    fn encode(&self, request: &ModelRequest) -> Result<WireRequest, ProviderError> {
        let request = self.rewriter.prepare(request);
        self.rewriter.rewrite(self.inner.encode(&request)?, &request)
    }

    fn decoder(&self, request: &ModelRequest) -> Box<dyn WireDecoder> {
        self.inner.decoder(request)
    }

    fn classify(&self, response: &ErrorResponse) -> ProviderError {
        self.inner.classify(response)
    }
}

/// What one request is sent on: its credential header, if the endpoint wants one, and what the credential that served
/// it tells the login behind it by. A refusal hands the whole attempt back, so the credential acts on that login and on
/// no other.
#[derive(Clone)]
pub struct Attempt {
    pub header: Option<(String, String)>,
    /// The credential's own; nothing else reads it.
    login: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl Attempt {
    /// A header with no login behind it (a key, or none).
    pub fn plain(header: Option<(String, String)>) -> Self {
        Self { header, login: None }
    }

    /// A header served under `login`, which [`Self::login`] gives back to the credential.
    pub fn served_under(header: Option<(String, String)>, login: impl std::any::Any + Send + Sync) -> Self {
        Self { header, login: Some(Arc::new(login)) }
    }

    pub fn login<T: std::any::Any>(&self) -> Option<&T> {
        self.login.as_ref()?.downcast_ref()
    }
}

/// What a credential answers a refusal with: the attempt the request is sent again on, and what was done to get it.
pub struct Recovered {
    pub attempt: Attempt,
    /// Whether the refused attempt's own login was renewed for this answer (its key read again, its token exchanged).
    /// False when another login, stored since, is returned as it is: nothing was tried for that one yet.
    pub exchanged: bool,
}

/// The credential of a request.
#[async_trait]
pub trait Credential: Send + Sync {
    /// What a request is sent on now.
    async fn attempt(&self) -> Result<Attempt, ProviderError>;

    /// The server refused `rejected`: the key is read again, or the token refreshed, of the login that attempt was served
    /// under and of no other. A login stored since is returned as it is. A credential that cannot change answers as
    /// [`Self::attempt`] does.
    async fn after_rejection(&self, _rejected: &Attempt) -> Result<Recovered, ProviderError> {
        Ok(Recovered { attempt: self.attempt().await?, exchanged: false })
    }

    /// The header alone, for a request that is not sent again when refused.
    async fn header(&self) -> Result<Option<(String, String)>, ProviderError> {
        Ok(self.attempt().await?.header)
    }

    /// Puts the credential header among the request's headers: after them all, unless the client the wire stands in for
    /// writes it elsewhere.
    fn place(&self, headers: &mut Vec<(String, String)>, header: (String, String)) {
        headers.push(header);
    }

    /// Whether a forced refresh can produce a different credential.
    fn refreshable(&self) -> bool {
        false
    }

    /// Whether a refusal (its status and body) is answered with a forced refresh and one resend: a 401, when the
    /// credential can refresh.
    fn refreshes_on(&self, status: u16, _body: &[u8]) -> bool {
        status == 401 && self.refreshable()
    }

    /// Whether the resend after a refresh needs a credential other than the refused one.
    fn resend_needs_new(&self) -> bool {
        true
    }

    /// Marks the error of a resend refused again after the refused login was renewed for it ([`Recovered::exchanged`]).
    fn refused_again(&self, _status: u16, _error: &mut ProviderError) {}

    /// The account `header` (a header this credential produced) signs in as, when the credential names one.
    fn account_of(&self, _header: &(String, String)) -> Option<String> {
        None
    }
}

/// One credential header that never changes (or none: a keyless endpoint).
pub struct StaticCredential(pub Option<(String, String)>);

#[async_trait]
impl Credential for StaticCredential {
    async fn attempt(&self) -> Result<Attempt, ProviderError> {
        Ok(Attempt::plain(self.0.clone()))
    }
}

/// A refusal the provider answers by sending the request once more at once, encoded anew (Grok's client-version gate,
/// `grok-oauth.mjs` `send`): true when the refused attempt's error is one.
pub type Resend = Arc<dyn Fn(&ProviderError) -> bool + Send + Sync>;
type MutatesState = Arc<dyn Fn(&ModelRequest) -> bool + Send + Sync>;

struct AttemptTarget<'a> {
    codec: &'a dyn WireCodec,
    driver: &'a ModelDriver,
    credential: &'a dyn Credential,
    resend: Option<&'a Resend>,
    label: &'a str,
    settings: &'a FirstByteSettings,
    stateful: bool,
}

/// One attempt of `codec` (an OpenAI-compatible wire: Chat Completions or Responses) through `driver` with `credential`:
/// a rejected credential is refreshed and the request sent again, or a refusal `resend` names is sent again at once;
/// either once, and never both. Every send is an attempt of the driver under the stream windows of the wire
/// ([`crate::providers::compat::adapter::stream_call`], labelled `label`, read from `settings`).
pub async fn run_attempt(
    codec: &dyn WireCodec,
    driver: &ModelDriver,
    credential: &dyn Credential,
    request: &ModelRequest,
    resend: Option<&Resend>,
    label: &str,
    settings: &FirstByteSettings,
) -> Result<Box<dyn ModelStream>, ProviderError> {
    run_attempt_with_state(AttemptTarget { codec, driver, credential, resend, label, settings, stateful: false }, request).await
}

async fn run_attempt_with_state(target: AttemptTarget<'_>, request: &ModelRequest) -> Result<Box<dyn ModelStream>, ProviderError> {
    let AttemptTarget { codec, driver, credential, resend, label, settings, stateful } = target;
    // The credential first: a rewriter may read identity it loads.
    let mut attempt = credential.attempt().await?;
    let mut wire = codec.encode(request)?;
    let mut again = false;
    let mut refreshed = false;
    raise_requesting(&request.options.send_identity, &wire.url);
    loop {
        let mut sent = wire.clone();
        if let Some(header) = attempt.header.clone() {
            credential.place(&mut sent.headers, header);
        }
        let identity = &request.options.send_identity;
        let call = stream_call(label.to_owned(), settings, identity, Some(shared_first_byte_gate(settings, identity, label.to_owned())), false);
        let (head, handle) = driver.send(&call, sent, MODEL_STREAM).await?;
        if head.is_success() {
            // `onStreamDelta('transport')` as the stream opens (`reportTransport`, openai-compat-chat-stream.mjs:75).
            identity.raise_transport();
            let stream = DecodedStream::new(head.body, codec.decoder(request)).driven(handle, identity.clone());
            let stream = if stateful { stream.with_stateful_request(true) } else { stream };
            return Ok(Box::new(stream));
        }
        let status = head.status;
        let rejected = head.read_all().await?;
        if again {
            let mut error = codec.classify(&rejected);
            if refreshed {
                credential.refused_again(status, &mut error);
            }
            return Err(error);
        }
        if !crate::providers::compat::login::opencode_go::gateway_owns_auth_recovery() && credential.refreshes_on(status, &rejected.body) {
            again = true;
            // The refusal is of the attempt this request was sent on, whatever login the credential holds by now.
            let next = credential.after_rejection(&attempt).await?;
            // A login stored since goes out untried: its refusal is its first, not a refresh that did not help.
            refreshed = next.exchanged;
            // The same rejected credential is not sent again, unless the provider resends whatever the refresh gave.
            if next.attempt.header != attempt.header || !credential.resend_needs_new() {
                attempt = next.attempt;
                continue;
            }
            return Err(codec.classify(&rejected));
        }
        let error = codec.classify(&rejected);
        if resend.is_some_and(|resend| resend(&error)) {
            again = true;
            // Node's gate calls `send` again: the resend is a request with an id of its own.
            request.options.send_identity.remint();
            wire = codec.encode(request)?;
            continue;
        }
        return Err(error);
    }
}

/// A [`ProviderAdapter`] over a fixed codec, transport and credential.
pub struct HttpAdapter {
    id: ProviderId,
    codec: Arc<dyn WireCodec>,
    /// The transport of every model exchange: its phase deadlines are the driver's.
    driver: ModelDriver,
    credential: Arc<dyn Credential>,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    listing: Option<Arc<dyn ModelListing>>,
    resend: Option<Resend>,
    retry_line: Option<mixdog_core_api::domain::provider::RetryLine>,
    /// The stream windows, from the environment as Node reads it.
    first_byte: FirstByteSettings,
    mutates_state: Option<MutatesState>,
}

impl HttpAdapter {
    pub fn new(id: ProviderId, codec: Arc<dyn WireCodec>, http: Arc<dyn HttpSend>, credential: Arc<dyn Credential>, policy: RetryPolicy) -> Self {
        #[cfg(feature = "count-work")]
        crate::work::provider_built();
        Self {
            id,
            codec,
            driver: ModelDriver::new(http),
            credential,
            policy,
            keepalive: KeepaliveSchedule::SPEC,
            listing: None,
            resend: None,
            retry_line: None,
            first_byte: FirstByteSettings::process(),
            mutates_state: None,
        }
    }

    pub fn from_rewrite<R: Rewriter + 'static>(
        id: ProviderId,
        codec: Arc<RewriteCodec<R>>,
        http: Arc<dyn HttpSend>,
        credential: Arc<dyn Credential>,
        policy: RetryPolicy,
    ) -> Self {
        let check_codec = Arc::clone(&codec);
        let mut adapter = Self::new(id, codec, http, credential, policy);
        adapter.mutates_state = Some(Arc::new(move |request| check_codec.mutates_server_state(request)));
        adapter
    }

    /// The stream windows of this adapter, when they are not the process environment's.
    pub fn with_first_byte(mut self, settings: FirstByteSettings) -> Self {
        self.first_byte = settings;
        self
    }

    /// The line the provider's ladder writes before each retry ([`ProviderAdapter::retry_line`]).
    pub fn with_retry_line(mut self, line: mixdog_core_api::domain::provider::RetryLine) -> Self {
        self.retry_line = Some(line);
        self
    }

    /// The refusals the provider sends again at once ([`Resend`]).
    pub fn with_resend(mut self, resend: Resend) -> Self {
        self.resend = Some(resend);
        self
    }

    /// The provider's model listing, served through [`ProviderAdapter::models`].
    pub fn with_listing(mut self, listing: Arc<dyn ModelListing>) -> Self {
        self.listing = Some(listing);
        self
    }
}

#[async_trait]
impl ProviderAdapter for HttpAdapter {
    fn release_send(&self, _group: &str) {}
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn codec(&self) -> &dyn WireCodec {
        self.codec.as_ref()
    }

    fn retry_policy(&self) -> &RetryPolicy {
        &self.policy
    }

    fn keepalive(&self) -> &KeepaliveSchedule {
        &self.keepalive
    }

    fn retry_line(&self, _model: &str) -> Option<mixdog_core_api::domain::provider::RetryLine> {
        self.retry_line.clone()
    }

    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        let stateful = self.mutates_state.as_ref().is_some_and(|check| check(&request));
        run_attempt_with_state(
            AttemptTarget {
                codec: self.codec.as_ref(),
                driver: &self.driver,
                credential: self.credential.as_ref(),
                resend: self.resend.as_ref(),
                label: self.id.as_str(),
                settings: &self.first_byte,
                stateful,
            },
            &request,
        )
        .await
    }

    fn models(&self) -> Option<&dyn ModelListing> {
        self.listing.as_deref()
    }

    /// Grok, the local runtime and a custom provider's Chat and Responses engines (`provider.nativePdf = false`).
    fn native_pdf(&self) -> bool {
        false
    }

    fn computer_coordinate_space(&self, model: &str) -> mixdog_core_api::domain::computer::CoordinateSpace {
        mixdog_core_api::domain::computer::CoordinateSpace::for_model(model)
    }

    fn served_model_may_change_coordinate_space(&self, _model: &str) -> bool {
        true
    }
}

/// A model endpoint on the test's clock, and the stall checks every lane that streams through the driver passes.
#[cfg(test)]
pub(crate) mod testing;
