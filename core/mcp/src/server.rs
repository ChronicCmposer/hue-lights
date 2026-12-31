use std::borrow::Cow;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, Limited};
use hue_harness_core::{
    FileStateLogger, FileToolMetricsLogger, Harness, HarnessOptions, StateUpdateLogger,
    ToolExecutor, ToolMetricsLogger, ToolMetricsWarning, resolve_startup_with_discovery,
};
use hue_scheduler::{ScheduledJobOrigin, SchedulerStore};
use hue_tools::{ToolDefinition, tool_definitions};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use libhue::{APPLICATION_KEY_ENV, BridgeTrustConfig, discover_bridge};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, CustomNotification,
    CustomRequest, CustomResult, ErrorCode, ErrorData, Implementation, JsonObject, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig, ServerNotification,
    Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{RoleServer, ServerHandler};
use serde_json::Value;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use tower_service::Service;

use crate::advertisement::{Advertisement, Advertiser, MdnsAdvertiser, ServiceRecord};
use crate::args::ServerOptions;
use crate::notifier::{NotificationSource, Notifier};
use crate::events::{
    EVENTS_ACTIVE_METHOD, EVENTS_EVENT_METHOD, EVENTS_EXTENSION, EVENTS_HEARTBEAT_METHOD,
    EVENTS_LIST_METHOD, EVENTS_STREAM_METHOD, EVENTS_TERMINATED_METHOD, EventSubscription,
    EventsHub, HEARTBEAT_INTERVAL_MS, StreamRequest, SubscriptionTermination, active_params,
    cancellation_request_id, event_params, events_extension_value, heartbeat_interval,
    heartbeat_params, parse_events_stream_params, request_key_from_request_id,
    terminated_params,
};
use crate::state_path::resolve_paths;

mod build_info {
    include!(env!("MCP_BUILD_INFO_RS"));
}

const SESSION_ID_META_KEY: &str = "ai.opencode/sessionID";
const MAX_REQUEST_BODY_BYTES: usize = 4 * 1024 * 1024;

type McpService = StreamableHttpService<McpHandler, NeverSessionManager>;

#[derive(Clone)]
struct McpHandler {
    executor: ToolExecutor,
    trust: BridgeTrustConfig,
    version: String,
    tool_slots: Arc<Semaphore>,
    events: EventsHub,
    source: NotificationSource,
    heartbeat_interval: Duration,
}

impl McpHandler {
    fn new(
        executor: ToolExecutor,
        trust: BridgeTrustConfig,
        events: EventsHub,
        source: NotificationSource,
        heartbeat_interval: Duration,
    ) -> Self {
        Self {
            executor,
            trust,
            version: build_info::VERSION.to_owned(),
            tool_slots: Arc::new(Semaphore::new(1)),
            events,
            source,
            heartbeat_interval,
        }
    }
}

fn mcp_tools() -> Vec<Tool> {
    tool_definitions().into_iter().map(tool_from_definition).collect()
}

fn tool_from_definition(definition: ToolDefinition) -> Tool {
    let schema = match definition.parameters() {
        Value::Object(map) => map.clone(),
        _ => JsonObject::new(),
    };
    Tool::new(
        definition.name().to_owned(),
        definition.description().to_owned(),
        schema,
    )
}

fn session_origin(context: &RequestContext<RoleServer>) -> Option<ScheduledJobOrigin> {
    let value = context.meta.get(SESSION_ID_META_KEY)?;
    let session_id = value.as_str()?;
    ScheduledJobOrigin::new(session_id.to_owned()).ok()
}

fn call_tool_blocking(
    executor: ToolExecutor,
    trust: BridgeTrustConfig,
    origin: Option<ScheduledJobOrigin>,
    name: String,
    arguments_json: String,
) -> CallToolResult {
    let outcome = executor.execute_json_with_job_origin(&name, &arguments_json, origin);
    let content = trust.redact(outcome.content());
    let block = ContentBlock::text(content);
    if outcome.is_error() {
        CallToolResult::error(vec![block])
    } else {
        CallToolResult::success(vec![block])
    }
}

impl ServerHandler for McpHandler {
    fn get_info(&self) -> ServerConfig {
        let mut extensions = BTreeMap::new();
        let extension = events_extension_value();
        extensions.insert(
            EVENTS_EXTENSION.to_owned(),
            extension.as_object().cloned().unwrap_or_default(),
        );
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_extensions_with(extensions)
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                "hue-lights-mcp",
                self.version.clone(),
            ))
            .with_protocol_version(ProtocolVersion::V_2026_07_28)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Owned(vec![ProtocolVersion::V_2026_07_28])
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + Send + '_ {
        std::future::ready(Ok(ListToolsResult::with_all_items(mcp_tools())))
    }

    fn on_custom_request(
        &self,
        request: CustomRequest,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CustomResult, ErrorData>> + Send + '_ {
        let events = self.events.clone();
        let source = self.source.clone();
        let heartbeat = self.heartbeat_interval;
        async move {
            match request.method.as_str() {
                EVENTS_LIST_METHOD => events.evaluate_events_list(request.params.as_ref()),
                EVENTS_STREAM_METHOD => {
                    let request = parse_events_stream_params(request.params.as_ref())?;
                    stream_events(events, source, request, context, heartbeat).await
                }
                _ => Err(ErrorData::new(
                    ErrorCode::METHOD_NOT_FOUND,
                    "Method not found",
                    None,
                )),
            }
        }
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResponse, ErrorData>> + Send + '_ {
        let origin = session_origin(&context);
        let executor = self.executor.clone();
        let trust = self.trust.clone();
        let tool_slots = self.tool_slots.clone();
        let name = request.name.to_string();
        let arguments_json = Value::Object(request.arguments.unwrap_or_default()).to_string();
        async move {
            let permit = tool_slots
                .acquire_owned()
                .await
                .map_err(|_| ErrorData::internal_error("tool execution gate closed", None))?;
            match tokio::task::spawn_blocking(move || {
                let _permit = permit;
                call_tool_blocking(executor, trust, origin, name, arguments_json)
            })
            .await
            {
                Ok(result) => Ok(result.into()),
                Err(error) => Err(ErrorData::internal_error(
                    format!("tool execution task failed: {error}"),
                    None,
                )),
            }
        }
    }
}

async fn send_event_notification(
    peer: &rmcp::service::Peer<RoleServer>,
    method: &str,
    params: Value,
) -> Result<(), ErrorData> {
    let notification =
        ServerNotification::CustomNotification(CustomNotification::new(method, Some(params)));
    peer.send_notification(notification)
        .await
        .map_err(|error| ErrorData::internal_error(format!("event notification failed: {error}"), None))
}

async fn stream_events(
    events: EventsHub,
    source: NotificationSource,
    request: StreamRequest,
    context: RequestContext<RoleServer>,
    heartbeat: Duration,
) -> Result<CustomResult, ErrorData> {
    let subscription_id = context.id.clone().into_json_value();
    let request_key = request_key_from_request_id(&subscription_id);
    let session_id = request.session_id().to_owned();
    let requested_cursor = request.cursor().map(str::to_owned);
    let mut subscription: EventSubscription = events.subscribe(request, request_key).map_err(|_| {
        ErrorData::new(
            ErrorCode(-32024),
            "too many event streams",
            None,
        )
    })?;
    let plan = {
        let source = source.clone();
        tokio::task::spawn_blocking(move || {
            source.replay_plan(&session_id, requested_cursor.as_deref())
        })
        .await
        .map_err(|error| {
            ErrorData::internal_error(format!("event replay task failed: {error}"), None)
        })?
        .map_err(|error| {
            ErrorData::internal_error(format!("event replay failed: {error}"), None)
        })?
    };
    let cursor = plan.cursor().map(str::to_owned);
    let truncated = plan.truncated();
    events.replay(subscription.id(), truncated, plan.records());
    let pending_ids = plan.pending_ids().to_vec();
    if !pending_ids.is_empty()
        && matches!(
            subscription.termination(),
            SubscriptionTermination::Live
        )
    {
        let source = source.clone();
        tokio::task::spawn_blocking(move || source.acknowledge(&pending_ids))
            .await
            .map_err(|error| {
                ErrorData::internal_error(
                    format!("event replay acknowledgement task failed: {error}"),
                    None,
                )
            })?
            .map_err(|error| {
                ErrorData::internal_error(
                    format!("event replay acknowledgement failed: {error}"),
                    None,
                )
            })?;
    }
    let interval = heartbeat_interval(heartbeat);
    let heartbeat_ms = interval.as_millis() as u64;
    let active = active_params(
        cursor.as_deref(),
        truncated,
        heartbeat_ms,
        &subscription_id,
    );
    send_event_notification(&context.peer, EVENTS_ACTIVE_METHOD, active).await?;
    let mut receiver = subscription
        .take_receiver()
        .ok_or_else(|| ErrorData::internal_error("event stream receiver unavailable", None))?;
    let mut heartbeat_tick = tokio::time::interval(interval);
    heartbeat_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    heartbeat_tick.tick().await;
    let mut last_cursor = cursor;
    let cancel = subscription.cancel_token();
    loop {
        tokio::select! {
            biased;
            _ = context.ct.cancelled() => {
                return Err(ErrorData::new(
                    ErrorCode(-32800),
                    "Request cancelled",
                    None,
                ));
            }
            _ = cancel.cancelled() => {
                match subscription.termination() {
                    SubscriptionTermination::Cancelled => {
                        return Err(ErrorData::new(
                            ErrorCode(-32800),
                            "Request cancelled",
                            None,
                        ));
                    }
                    _ => {
                        let terminated = terminated_params(&subscription_id);
                        let _ = send_event_notification(
                            &context.peer,
                            EVENTS_TERMINATED_METHOD,
                            terminated,
                        )
                        .await;
                        return Err(ErrorData::internal_error("event stream terminated", None));
                    }
                }
            }
            maybe = receiver.recv() => {
                match maybe {
                    Some(record) => {
                        last_cursor = Some(record.cursor().to_owned());
                        let params = event_params(&record, &subscription_id);
                        send_event_notification(&context.peer, EVENTS_EVENT_METHOD, params).await?;
                    }
                    None => {
                        let terminated = terminated_params(&subscription_id);
                        let _ = send_event_notification(
                            &context.peer,
                            EVENTS_TERMINATED_METHOD,
                            terminated,
                        )
                        .await;
                        return Err(ErrorData::internal_error("event stream terminated", None));
                    }
                }
            }
            _ = heartbeat_tick.tick() => {
                let params = heartbeat_params(last_cursor.as_deref(), &subscription_id);
                send_event_notification(&context.peer, EVENTS_HEARTBEAT_METHOD, params).await?;
            }
        }
    }
}

fn error_response(
    status: StatusCode,
    message: &'static str,
) -> Response<BoxBody<Bytes, Infallible>> {
    let body: BoxBody<Bytes, Infallible> = Full::new(Bytes::from_static(message.as_bytes())).boxed();
    Response::builder()
        .status(status)
        .header("content-type", "text/plain")
        .body(body)
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()))
}

async fn handle_request(
    request: Request<Incoming>,
    mut service: McpService,
    events: EventsHub,
) -> Result<Response<BoxBody<Bytes, Infallible>>, Infallible> {
    if request.uri().path() != "/mcp" {
        return Ok(error_response(StatusCode::NOT_FOUND, "not found"));
    }
    if request.method() != http::Method::POST {
        return service.call(request).await;
    }
    let (parts, body) = request.into_parts();
    let collected = match Limited::new(body, MAX_REQUEST_BODY_BYTES).collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(_) => return Ok(error_response(StatusCode::PAYLOAD_TOO_LARGE, "payload too large")),
    };
    if let Some(request_key) = cancellation_request_id(&collected) {
        events.cancel_request(&request_key);
        let response = Response::builder()
            .status(StatusCode::ACCEPTED)
            .body(Full::new(Bytes::new()).boxed())
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()));
        return Ok(response);
    }
    let rebuilt = Request::from_parts(parts, Full::new(collected));
    service.call(rebuilt).await
}

async fn handle_connection(
    stream: TcpStream,
    service: McpService,
    events: EventsHub,
    cancel: CancellationToken,
) {
    let io = TokioIo::new(stream);
    let connection = http1::Builder::new().serve_connection(
        io,
        service_fn(move |request| {
            let service = service.clone();
            let events = events.clone();
            async move { handle_request(request, service, events).await }
        }),
    );
    tokio::pin!(connection);
    tokio::select! {
        _ = connection.as_mut() => {}
        _ = cancel.cancelled() => {
            connection.as_mut().graceful_shutdown();
            let _ = connection.await;
        }
    }
}

async fn accept_loop(
    listener: TcpListener,
    service: McpService,
    events: EventsHub,
    cancel: CancellationToken,
) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let service = service.clone();
                        let events = events.clone();
                        let cancel = cancel.clone();
                        connections.spawn(handle_connection(stream, service, events, cancel));
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    connections.abort_all();
    while connections.join_next().await.is_some() {}
}

fn redact_secret(secret: &str, text: &str) -> String {
    if secret.is_empty() {
        text.to_owned()
    } else {
        text.replace(secret, "[REDACTED]")
    }
}

pub struct Server {
    address: SocketAddr,
    cancel: CancellationToken,
    runtime: Option<tokio::runtime::Runtime>,
    accept_task: Option<JoinHandle<()>>,
    harness: Option<Harness>,
    advertisement: Option<Box<dyn Advertisement>>,
    events: EventsHub,
    notifier: Option<Notifier>,
}

impl Server {
    pub fn start<F>(options: &ServerOptions, env: &F) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<String>,
    {
        Self::start_with_advertiser(options, env, &MdnsAdvertiser)
    }

    pub fn start_with_advertiser<F, A>(
        options: &ServerOptions,
        env: &F,
        advertiser: &A,
    ) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<String>,
        A: Advertiser + ?Sized,
    {
        Self::start_with_advertiser_and_heartbeat(
            options,
            env,
            advertiser,
            Duration::from_millis(HEARTBEAT_INTERVAL_MS),
        )
    }

    pub fn start_with_advertiser_and_heartbeat<F, A>(
        options: &ServerOptions,
        env: &F,
        advertiser: &A,
        heartbeat: Duration,
    ) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<String>,
        A: Advertiser + ?Sized,
    {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| format!("could not build runtime: {error}"))?;
        let resolution = runtime
            .block_on(resolve_startup_with_discovery(
                options.bridge(),
                env,
                discover_bridge,
            ))
            .map_err(|error| error.to_string())?;
        let (endpoint, trust) = resolution.into_parts();
        let paths = resolve_paths(options.state_dir(), env)?;
        let listener = runtime
            .block_on(TcpListener::bind(("127.0.0.1", options.port())))
            .map_err(|error| {
                format!(
                    "failed to bind loopback HTTP listener on 127.0.0.1:{}: {error}",
                    options.port()
                )
            })?;
        let address = listener
            .local_addr()
            .map_err(|error| format!("failed to read loopback HTTP address: {error}"))?;
        let app_key = env(APPLICATION_KEY_ENV).unwrap_or_default();
        let secrets = [app_key.as_str()];
        let logger: Arc<dyn StateUpdateLogger> =
            match FileStateLogger::open_with_redaction(paths.state_log(), &secrets) {
                Ok(logger) => Arc::new(logger),
                Err(error) => return Err(error.to_string()),
            };
        let metrics_logger: Arc<dyn ToolMetricsLogger> =
            match FileToolMetricsLogger::open(paths.metrics_log()) {
                Ok(logger) => Arc::new(logger),
                Err(error) => return Err(error.to_string()),
            };
        let warning_secret = app_key.clone();
        let warning: ToolMetricsWarning = Arc::new(move |message: &str| {
            eprintln!(
                "hue-lights-mcp: {}",
                redact_secret(&warning_secret, message)
            );
        });
        let scheduler_store = SchedulerStore::new(paths.scheduler());
        let harness_options = HarnessOptions::new(endpoint, trust.clone())
            .with_logger(logger)
            .with_scheduler_store(scheduler_store.clone())
            .with_tool_metrics(metrics_logger, warning);
        let harness = Harness::start(harness_options).map_err(|error| error.to_string())?;
        let events = EventsHub::new();
        let source = NotificationSource::new(scheduler_store, vec![app_key.clone()]);
        let notifier = match Notifier::start(source.clone(), events.clone()) {
            Ok(notifier) => notifier,
            Err(error) => {
                let _ = harness.shutdown();
                return Err(error);
            }
        };
        let handler = McpHandler::new(
            harness.tool_executor(),
            trust,
            events.clone(),
            source,
            heartbeat,
        );
        let cancel = CancellationToken::new();
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_stateless_protocol_metadata_required(true)
            .with_cancellation_token(cancel.clone());
        let service = StreamableHttpService::new(
            move || Ok(handler.clone()),
            Arc::new(NeverSessionManager::default()),
            config,
        );
        let accept_cancel = cancel.clone();
        let accept_task = runtime.spawn(accept_loop(listener, service, events.clone(), accept_cancel));
        let mut server = Self {
            address,
            cancel,
            runtime: Some(runtime),
            accept_task: Some(accept_task),
            harness: Some(harness),
            advertisement: None,
            events,
            notifier: Some(notifier),
        };
        let record = ServiceRecord::new(address.port());
        match advertiser.advertise(&record) {
            Ok(advertisement) => server.advertisement = Some(advertisement),
            Err(error) => {
                let _ = server.shutdown();
                return Err(format!("mDNS advertisement failed: {error}"));
            }
        }
        Ok(server)
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    pub fn events(&self) -> EventsHub {
        self.events.clone()
    }

    pub fn shutdown(mut self) -> Result<(), String> {
        let advertisement_result = self.unregister_advertisement();
        let notifier_result = self.stop_notifier();
        self.events.shutdown();
        self.stop_accept();
        let accept_result = self.join_accept();
        let harness_result = match self.harness.take() {
            Some(harness) => harness
                .shutdown()
                .map_err(|error| format!("harness shutdown failed: {error}")),
            None => Ok(()),
        };
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
        notifier_result?;
        advertisement_result?;
        accept_result?;
        harness_result?;
        Ok(())
    }

    fn stop_notifier(&mut self) -> Result<(), String> {
        match self.notifier.take() {
            Some(mut notifier) => notifier.shutdown(),
            None => Ok(()),
        }
    }

    fn unregister_advertisement(&mut self) -> Result<(), String> {
        match self.advertisement.take() {
            Some(mut advertisement) => advertisement.unregister(),
            None => Ok(()),
        }
    }

    fn stop_accept(&self) {
        self.cancel.cancel();
    }

    fn join_accept(&mut self) -> Result<(), String> {
        let Some(task) = self.accept_task.take() else {
            return Ok(());
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return Ok(());
        };
        runtime.block_on(async {
            match tokio::time::timeout(Duration::from_secs(5), task).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(format!("MCP accept task failed: {error}")),
                Err(_) => Err("MCP accept task did not stop in time".to_owned()),
            }
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.unregister_advertisement();
        let _ = self.stop_notifier();
        self.events.shutdown();
        self.stop_accept();
        if let Some(harness) = self.harness.take() {
            let _ = harness.shutdown();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

pub fn run<F>(args: &[String], env: F) -> u8
where
    F: Fn(&str) -> Option<String>,
{
    let app_key = env(APPLICATION_KEY_ENV).unwrap_or_default();
    let command = match crate::args::parse_args(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("hue-lights-mcp: {}\n{}", error.message(), crate::args::USAGE);
            return 2;
        }
    };
    let options = match command {
        crate::args::Command::Help => {
            println!("{}", crate::args::help_text());
            return 0;
        }
        crate::args::Command::Version => {
            println!(
                "{}",
                crate::args::version_text(build_info::VERSION, build_info::COMMIT)
            );
            return 0;
        }
        crate::args::Command::Run(options) => options,
    };
    if let Err(error) = install_signal_handlers() {
        eprintln!("hue-lights-mcp: startup failed: {error}");
        return 1;
    }
    SHUTDOWN_SIGNAL.store(false, std::sync::atomic::Ordering::SeqCst);
    let server = match Server::start(&options, &env) {
        Ok(server) => server,
        Err(error) => {
            eprintln!(
                "hue-lights-mcp: startup failed: {}",
                redact_secret(&app_key, &error)
            );
            return 1;
        }
    };
    eprintln!("hue-lights-mcp: listening on http://{}/mcp", server.local_addr());
    while !shutdown_signal_received() {
        std::thread::sleep(Duration::from_millis(20));
    }
    match server.shutdown() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!(
                "hue-lights-mcp: shutdown failed: {}",
                redact_secret(&app_key, &error)
            );
            1
        }
    }
}

static SHUTDOWN_SIGNAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

extern "C" fn handle_signal(_signal: libc::c_int) {
    SHUTDOWN_SIGNAL.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn install_signal_handlers() -> Result<(), String> {
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handle_signal as usize;
    if unsafe { libc::sigemptyset(&mut action.sa_mask) } != 0 {
        return Err("failed to initialize signal mask".to_owned());
    }
    action.sa_flags = 0;
    for signal in [libc::SIGTERM, libc::SIGINT] {
        if unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) } != 0 {
            return Err(format!("failed to install signal handler {signal}"));
        }
    }
    Ok(())
}

fn shutdown_signal_received() -> bool {
    SHUTDOWN_SIGNAL.load(std::sync::atomic::Ordering::SeqCst)
}
