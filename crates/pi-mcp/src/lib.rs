//! Model Context Protocol (MCP) client and configuration support for pi-rs.

#![forbid(unsafe_code)]

mod auth_provider;
mod client;
mod crypto;
mod errors;
mod jscompat;
mod oauth;
mod protocol;
mod testing;
mod transports;
mod url;

pub use auth_provider::{AuthProvider, UnauthorizedContext};
pub use client::{AbortState, ClientState, McpClient, McpClientOptions, McpRequestOptions, RootsSource};
pub use errors::{is_transient_status, response_error_from, to_error, McpFailure};
pub use oauth::callback::{
    build_server, plain_text, HandleOutcome, OAuthCallback, OAuthCallbackPage,
    OAuthCallbackRouter, OAuthCallbackServerOptions, OAuthHttpListener, Reply,
};
pub use oauth::discovery::{
    build_authorization_server_discovery_urls, discover_authorization_server_metadata,
    discover_oauth_server_info, discover_protected_resource_metadata, is_discovery_miss,
    parse_www_authenticate, path_suffix, resource_url_from_server_url, select_resource,
    DiscoverOptions, OAuthChallenge,
};
pub use oauth::flow::{
    adapt_oauth_provider, application_type, authorize_mcp, exchange_authorization_code, loopback,
    pkce, refresh_authorization, register_client, run_flow, secure_endpoint,
    select_client_auth_method, start_authorization, step_up_scope, with_scope,
    AddClientAuthentication, AdaptedOAuthProvider, ExchangeCodeOptions, FlowContext, FormBody,
    OAuthClientMetadataDocument, OAuthClientProvider, OAuthFlowOptions, OAuthFlowResult,
    RefreshOptions, RegisterClientOptions, StartAuthorizationOptions, TokenRequestOptions,
};
pub use oauth::provider::{
    McpOAuthProvider, McpOAuthProviderOptions, McpOAuthState, McpOAuthStateStore, McpRandom,
    MemoryOAuthStateStore,
};
pub use oauth::types::{
    is_http_url, parse_authorization_server_metadata, parse_client_information, parse_oauth_tokens,
    parse_protected_resource_metadata,
};
pub use protocol::content::{to_llm_content, LlmContent};
pub use protocol::jsonrpc::{
    is_finite_number, is_json_rpc_notification, is_json_rpc_request, is_json_rpc_response,
    mcp_abort_error, mcp_connection_closed_error, mcp_error, mcp_timeout_error,
    parse_json_rpc_message, JsonRpcErrorObject, JsonRpcId, JsonRpcMessage, JsonRpcResponse,
    CODE_INTERNAL_ERROR, CODE_INVALID_PARAMS, CODE_INVALID_REQUEST, CODE_METHOD_NOT_FOUND,
    CODE_PARSE_ERROR, JSON_RPC_ERROR_CODES,
};
pub use protocol::types::{
    is_supported_protocol_version, LATEST_PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS,
};
pub use testing::{create_in_memory_transport_pair, InMemoryTransport};
pub use transports::stdio::{
    ChildEvent, ChildProcess, CloseTimerWheel, ProcessGroupKiller, ProcessGroupRegistry,
    ProcessSpawner, StdioTransport, StdioTransportOptions, DEFAULT_CLOSE_TIMEOUT_MS,
    DEFAULT_MAX_STDERR_BYTES, STDIN_CLOSE_GRACE_MS,
};
pub use transports::streamable_http::{
    consume_sse_stream, needs_authorization, ConsumeSseHandlers, HttpFetchInit, HttpResponse,
    HttpResponseBody, McpFetch, SseEvent, StreamableHttpReconnectOptions, StreamableHttpTransport,
    StreamableHttpTransportOptions, StreamingUtf8,
};
pub use transports::transport::{
    EventQueue, IncomingEvent, McpTransport, McpTransportSendOptions, DEFAULT_MAX_MESSAGE_BYTES,
};
pub use url::Url;

pub use crypto::{base64, base64url, hex, sha256};
