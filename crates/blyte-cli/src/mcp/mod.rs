//! Core Model Context Protocol (MCP) configuration, transports, client, and CLI.

pub mod cli;
pub mod client;
pub mod config;
pub mod http;
pub mod manager;
pub mod oauth;
pub mod protocol;
pub mod stdio;

pub use client::{McpClient, McpTransport, DEFAULT_TIMEOUT, DEFAULT_TOOL_CALL_TIMEOUT};
pub use config::{
    add_user_server, expand_env_vars, load_config_file, load_configured_servers,
    project_config_path, remove_user_server, save_config_file, trust_store_path, user_config_dir,
    user_config_path, validate_server_name, ApprovalPolicy, ConfiguredServer, EnvLookup,
    McpConfigError, McpConfigFile, OAuthClientConfig, ProjectTrustStore, ResolvedOAuthClientConfig,
    ServerConfig, ServerSource, ServerTransport, ToolApprovalMode, TransportKind,
};
pub use http::StreamableHttpTransport;
pub use manager::{
    format_exposed_tool_name, sanitize_name_segment, McpManager, McpOAuthSnapshot,
    McpServerSnapshot, McpToolInfo, OAuthConfigPatch, ServerStatus,
    DEFERRED_SCHEMA_BYTES_THRESHOLD, DEFERRED_TOOL_COUNT_THRESHOLD, MAX_LOADED_DEFERRED_TOOLS,
    MAX_QUERY_ACTIVATIONS, MCP_LOAD_TOOLS_NAME,
};
pub use oauth::{
    compute_code_challenge_s256, generate_code_verifier, generate_state, logout_server,
    parse_www_authenticate_param, prepare_oauth_flow, prepare_oauth_flow_with_config,
    refresh_access_token, refresh_access_token_with_config,
    refresh_or_adopt_access_token_with_config, resolve_bearer_token_at_with_config,
    resolve_bearer_token_with_config, AuthorizationServerMetadata, McpAuthStore, McpOAuthError,
    PendingOAuthFlow, ProtectedResourceMetadata, StoredServerAuth, TokenRecovery,
    DEFAULT_CALLBACK_TIMEOUT, DEFAULT_EXPIRY_MARGIN_SECS, DEFAULT_OAUTH_HTTP_TIMEOUT,
};
pub use protocol::{
    ContentBlock, ImplementationInfo, InitializeResult, JsonRpcErrorObject, JsonRpcNotification,
    JsonRpcRequest, JsonRpcResponse, McpError, ResourceContent, Tool, ToolAnnotations,
    ToolCallResult, ToolsListResult, JSONRPC_VERSION, MCP_PROTOCOL_VERSION,
};
pub use stdio::StdioTransport;
