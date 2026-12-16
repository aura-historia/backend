//! `review-mcp`: the review console's tools for one review agent of `agent` authoring mode, as an
//! MCP server over stdio. It is a thin client of the console API: every tool shapes one or a few
//! console requests with the role's bearer token and maps the answer, and the console decides
//! everything, so the server has no database access and no review policy of its own. A role's
//! server lists and runs only that role's tools, started with `--review` only on that review,
//! refuses any URL off the review's ListingSource before a request is sent, and answers within a
//! size bound. No answer carries a token, cookie or
//! header. The operator contract is in `docs/crawler/operations.md` (review MCP server).

mod bounds;
mod console;
mod errors;
mod server;
mod settings;
mod token_file;
mod tools;
mod views;
mod wire;

pub use console::{ConsoleClient, ConsoleClientError, ConsoleError, ConsoleRefusal};
pub use server::ReviewMcpServer;
pub use settings::{
    AgentRole, DEFAULT_REVIEW_CONSOLE_URL, REVIEW_AGENT_TOKEN_FILE_ENV, REVIEW_CONSOLE_URL_ENV,
    ReviewConsoleAccess, ReviewMcpSettings, ReviewMcpSettingsError, ReviewScope,
};
pub use token_file::{RoleTokenFile, TokenFileError};
pub use tools::{
    Polling, ToolContext, ToolSchemaError, review_artifact_type, tools_for, tools_for_artifact,
};

use rmcp::ServiceExt;
use tokio::io::{AsyncRead, AsyncWrite};
use tracing::{info, warn};

#[derive(Debug, thiserror::Error)]
pub enum ReviewMcpError {
    #[error(transparent)]
    Client(#[from] ConsoleClientError),
    #[error(transparent)]
    Tools(#[from] ToolSchemaError),
    #[error("the MCP session could not start")]
    Initialize(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("the MCP session ended abnormally")]
    Session(#[source] tokio::task::JoinError),
}

/// Serves the role's tools over the MCP session on `reader` and `writer`, such as the process's
/// stdin and stdout, until the client closes it. The role's token is read before the session
/// starts, so a process without a readable token file fails at once.
pub async fn serve<R, W>(
    settings: ReviewMcpSettings,
    polling: Polling,
    reader: R,
    writer: W,
) -> Result<(), ReviewMcpError>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let ReviewMcpSettings {
        role,
        scope,
        console_url,
        token_file,
    } = settings;
    let console = ConsoleClient::new(&console_url, RoleTokenFile::new(token_file.clone(), role))?;
    let context = ToolContext::new(console, polling);
    let (artifact_type, tools) = match scope {
        ReviewScope::Only(review_id) => match review_artifact_type(&context, review_id).await {
            Ok(artifact_type) => {
                let tools = tools_for_artifact(role, &artifact_type)?;
                (Some(artifact_type), tools)
            }
            Err(error) => {
                warn!(
                    error = %error,
                    "Cannot read the review's artifact type at startup; serving every tool of the role"
                );
                (None, tools_for(role)?)
            }
        },
        ReviewScope::AnyReview | ReviewScope::OnlySource(_) => (None, tools_for(role)?),
    };
    let server = ReviewMcpServer::new(role, scope, tools, context);
    info!(
        role = role.as_str(),
        scope = ?scope,
        artifact_type = artifact_type.as_deref().unwrap_or(""),
        console_url = %console_url,
        token_file = %token_file.display(),
        tools = server.tools().len(),
        "Review MCP server serving its role's tools"
    );
    let session = server
        .serve((reader, writer))
        .await
        .map_err(|error| ReviewMcpError::Initialize(Box::new(error)))?;
    let reason = session.waiting().await.map_err(ReviewMcpError::Session)?;
    info!(reason = ?reason, "Review MCP session ended");
    Ok(())
}
