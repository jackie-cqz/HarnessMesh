use clap::Parser;

/// HarnessMesh MCP server over stdio. Add it to any agent's MCP configuration.
#[derive(Parser)]
struct Args {
    /// Node directory; defaults to ~/.harnessmesh like the `hmesh` CLI.
    #[arg(long)]
    data_dir: Option<std::path::PathBuf>,
    /// Set by HarnessMesh for an agent session: the tools act for that session.
    #[arg(long, hide = true)]
    session: Option<uuid::Uuid>,
    /// Use the credentials of a specific native Agent profile.
    #[arg(long, conflicts_with = "session")]
    profile: Option<uuid::Uuid>,
    #[arg(long, requires = "profile")]
    installation: Option<uuid::Uuid>,
}
#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args = Args::parse();
    let dir = args.data_dir.unwrap_or_else(hmesh_mcp::default_data_dir);
    match hmesh_mcp::serve_stdio_profile(&dir, args.session, args.profile, args.installation).await
    {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hmesh-mcp stopped: {error}");
            std::process::ExitCode::from(1)
        }
    }
}
