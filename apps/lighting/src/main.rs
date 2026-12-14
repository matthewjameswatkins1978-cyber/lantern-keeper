use std::{env, net::SocketAddr, sync::Arc};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use lighting_cli::{
    CliCommand, CorrectionCommand, default_service_url, run_cli_command, validate_service_url,
};
use lighting_service::source_ops::SourceService;
use lighting_service::tethers_engine_client::{TethersEngineClient, TethersEngineError};
use lighting_service::{
    AppState, EpisodeAssociationService, EpisodeService, LedgerService, MarkerRetrievalService,
    MarkerService, MemoryService, ProjectRetrievalService, ProjectService, build_public_router,
    build_router,
};
use lighting_store_surreal::{
    ExportSummary, StoreConfig, SurrealEpistemicRepository, SurrealLedgerRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

mod bridge_github;
mod hosted_mcp;
mod mcp;
mod mcp_http;
mod trust_console;

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 4317;
const EXPECTED_SURREALDB_VERSION: &str = "4.0.1";
/// SurrealDB server versions explicitly qualified for this release.
/// Keep this an exact allowlist (never a blanket `4.0.*` wildcard).
const QUALIFIED_SURREALDB_VERSIONS: &[&str] = &["4.0.1", "4.0.2"];

fn is_qualified_surrealdb_version(version: &str) -> bool {
    let normalized = version
        .trim()
        .strip_prefix("surrealdb-")
        .unwrap_or(version.trim());
    QUALIFIED_SURREALDB_VERSIONS.contains(&normalized)
}
// Doctor accepts any store whose recorded schema version is not ahead of this
// build's native version: a partial store (a CLI-path store at 10 or 12) is
// healthy and migratable, so equality with one constant would report it as a
// WARNING — the exact defect this replaced. A store AHEAD of the binary is
// still refused below: the older binary cannot know what the newer schema
// means. The migration stamps themselves live in
// lighting_store_surreal::schema (monotone, one authority).

/// Stack size for runtime worker threads.
///
/// Embedded SurrealKV 4.0.1 needs far more stack than the platform default for a
/// runtime worker: on Windows a service started with default stacks aborts with
/// `thread 'tokio-rt-worker' has overflowed its stack` while opening an existing
/// store, which presents as an unexplained 0xC00000FD. One explicit size removes
/// the whole class, for every command, and keeps it out of the environment.
const RUNTIME_THREAD_STACK_BYTES: usize = 32 * 1024 * 1024;

fn durable_runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(RUNTIME_THREAD_STACK_BYTES)
        .build()
        .context("failed to create tokio runtime")
}

fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    let cli = Cli::parse();

    match cli.command {
        Command::Serve => {
            init_tracing();
            let rt = durable_runtime()?;
            rt.block_on(async {
                tokio::spawn(serve())
                    .await
                    .context("Lighting service task panicked")?
            })
        }
        Command::Version => {
            println!("Lighting {} (Lantern Keeper)", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Mcp => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            mcp::run(&url)
        }
        Command::McpHttp { host, port } => {
            init_tracing();
            let url = cli.service_url.unwrap_or_else(default_service_url);
            let rt = durable_runtime()?;
            rt.block_on(mcp_http::run(&url, &host, port))
        }
        Command::Doctor { json } => {
            init_tracing();
            // Doctor opens an existing embedded SurrealKV store and, on Windows,
            // overflows the main-thread stack when it does (measured: exit
            // 0xC00000FD on the second run against a store created by a first).
            // Run it on an explicitly sized thread so the packaged path works
            // without requiring RUST_MIN_STACK in the environment.
            std::thread::Builder::new()
                .name("doctor".to_owned())
                .stack_size(32 * 1024 * 1024)
                .spawn(move || -> anyhow::Result<()> {
                    let rt = durable_runtime()?;
                    rt.block_on(async { doctor(json).await })
                })
                .context("failed to spawn doctor thread")?
                .join()
                .map_err(|_| anyhow::anyhow!("doctor thread panicked"))?
        }
        Command::Health { json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::Health { json })
        }
        Command::SourceAdd {
            path,
            title,
            kind,
            json,
        } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(
                &url,
                CliCommand::SourceAdd {
                    path,
                    title,
                    kind,
                    json,
                },
            )
        }
        Command::SourceShow { source_id, json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::SourceShow { source_id, json })
        }
        Command::SourceHistory { path, kind, json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::SourceHistory { path, kind, json })
        }
        Command::Retrieve { phrase, json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::Retrieve { phrase, json })
        }
        Command::Remember {
            content,
            kind,
            project_id,
            confidence,
            importance,
            derived_from,
            supersedes,
            contradicts,
            supports,
            agent,
            json,
        } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(
                &url,
                CliCommand::Remember {
                    content,
                    kind,
                    project_id,
                    confidence,
                    importance,
                    derived_from,
                    supersedes,
                    contradicts,
                    supports,
                    agent,
                    json,
                },
            )
        }
        Command::Recall {
            project_id,
            phrase,
            include_inactive,
            json,
        } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(
                &url,
                CliCommand::Recall {
                    project_id,
                    phrase,
                    include_inactive,
                    json,
                },
            )
        }
        Command::Context {
            project_id,
            query,
            json,
        } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(
                &url,
                CliCommand::Context {
                    project_id,
                    query,
                    json,
                },
            )
        }
        Command::ContextPack {
            query,
            actor,
            project_hints,
            item_budget,
            token_budget,
            json,
        } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(
                &url,
                CliCommand::ContextPack {
                    query,
                    actor,
                    project_hints,
                    item_budget,
                    token_budget,
                    json,
                },
            )
        }
        Command::MemorySupersede { memory_id, json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::MemorySupersede { memory_id, json })
        }
        Command::Correction { command } => match command {
            CorrectionCommand::Record {
                target_belief_id,
                correction_text,
                replacement_value,
                json,
            } => {
                let url = cli.service_url.unwrap_or_else(default_service_url);
                run_cli_command(
                    &url,
                    CliCommand::Correction {
                        command: CorrectionCommand::Record {
                            target_belief_id,
                            correction_text,
                            replacement_value,
                            json,
                        },
                    },
                )
            }
        },
        Command::LedgerIngest { path, json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::LedgerIngest { path, json })
        }
        Command::BasicMemoryImport {
            path,
            dry_run,
            json,
        } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(
                &url,
                CliCommand::BasicMemoryImport {
                    path,
                    dry_run,
                    json,
                },
            )
        }
        Command::Export { output } => {
            init_tracing();
            let rt = durable_runtime()?;
            rt.block_on(async {
                tokio::spawn(export_data(output))
                    .await
                    .context("Lighting export task panicked")?
            })
        }
        Command::Restore { input } => {
            init_tracing();
            let rt = durable_runtime()?;
            rt.block_on(async {
                tokio::spawn(restore_data(input))
                    .await
                    .context("Lighting restore task panicked")?
            })
        }
        Command::D1Convert {
            input,
            output,
            fence_id,
            require_complete,
            report,
        } => {
            let rt = durable_runtime()?;
            rt.block_on(d1_convert(
                input,
                output,
                fence_id,
                require_complete,
                report,
            ))
        }
        Command::ProjectHandoff { project_id, json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::ProjectHandoff { project_id, json })
        }
        Command::ProjectRecordResult {
            project_id,
            path,
            title,
            json,
        } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(
                &url,
                CliCommand::ProjectRecordResult {
                    project_id,
                    path,
                    title,
                    json,
                },
            )
        }
        Command::ProjectCreate { name, json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::ProjectCreate { name, json })
        }
        Command::ProjectList { json } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(&url, CliCommand::ProjectList { json })
        }
        Command::ProjectAddFile {
            project_id,
            path,
            title,
            kind,
            json,
        } => {
            let url = cli.service_url.unwrap_or_else(default_service_url);
            run_cli_command(
                &url,
                CliCommand::ProjectAddFile {
                    project_id,
                    path,
                    title,
                    kind,
                    json,
                },
            )
        }
        Command::Bridge(bridge_github::BridgeSubcommand::Github(subcmd)) => {
            init_tracing();
            let url = cli.service_url.unwrap_or_else(default_service_url);
            let rt = durable_runtime()?;
            rt.block_on(async {
                match subcmd {
                    bridge_github::BridgeGithubSubcommand::Once {
                        post_repo,
                        git_repo,
                        state_path,
                        push,
                    } => {
                        let config = bridge_github::runner::BridgeConfig {
                            service_url: url,
                            post_repo_path: post_repo,
                            git_repo_path: git_repo,
                            state_path,
                            poll_interval_secs: 30,
                            push,
                            audit_token: std::env::var("LANTERN_TETHERS_AUDIT_TOKEN").ok(),
                            tethers_engine_path:
                                bridge_github::tethers::TethersGate::find_default_engine_path(),
                        };
                        let runner = bridge_github::runner::BridgeRunner::new(config);
                        runner.run_once().await
                    }
                    bridge_github::BridgeGithubSubcommand::Run {
                        post_repo,
                        git_repo,
                        state_path,
                        poll_interval_secs,
                        push,
                    } => {
                        let config = bridge_github::runner::BridgeConfig {
                            service_url: url,
                            post_repo_path: post_repo,
                            git_repo_path: git_repo,
                            state_path,
                            poll_interval_secs,
                            push,
                            audit_token: std::env::var("LANTERN_TETHERS_AUDIT_TOKEN").ok(),
                            tethers_engine_path:
                                bridge_github::tethers::TethersGate::find_default_engine_path(),
                        };
                        let runner = bridge_github::runner::BridgeRunner::new(config);
                        runner.run_daemon().await
                    }
                    bridge_github::BridgeGithubSubcommand::Doctor {
                        post_repo,
                        git_repo,
                        state_path,
                        json,
                    } => {
                        let report = bridge_github::doctor::DoctorReport::run(
                            &url,
                            &post_repo,
                            git_repo.as_deref(),
                            &state_path,
                        )
                        .await;
                        report.print_diagnostics(json);
                        Ok(())
                    }
                }
            })
        }
    }
}

#[derive(Debug, Parser)]
#[command(name = "lighting", about = "Lantern Keeper's Lighting")]
struct Cli {
    /// Lighting service URL (for CLI commands that talk to the service).
    #[arg(long, env = "LIGHTING_SERVICE_URL", value_parser = validate_service_url)]
    service_url: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the local Lighting HTTP service.
    Serve,
    /// Print the Lighting version.
    Version,
    /// Run the local stdio MCP bridge over the Lighting HTTP service.
    Mcp,
    /// Run the read-only Streamable HTTP MCP adapter over the Lighting HTTP service.
    McpHttp {
        /// Loopback interface for the MCP endpoint.
        #[arg(long, env = "LIGHTING_MCP_HTTP_HOST", default_value = DEFAULT_HOST)]
        host: String,
        /// Port for the MCP endpoint.
        #[arg(long, env = "LIGHTING_MCP_HTTP_PORT", default_value_t = 4318)]
        port: u16,
    },
    /// Inspect the local Lantern and SurrealDB development baseline.
    Doctor {
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Check Lighting service readiness.
    Health {
        #[arg(long)]
        json: bool,
    },
    /// Add a file as a new Source.
    SourceAdd {
        /// Path to the file.
        path: std::path::PathBuf,
        /// Source title (default: normalised absolute path).
        #[arg(long)]
        title: Option<String>,
        /// Source kind (default: inferred from extension).
        #[arg(long, value_parser = ["markdown", "plain_text"])]
        kind: Option<String>,
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Show a Source by ID.
    SourceShow {
        /// Source ID (UUID).
        source_id: String,
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Show revision history for a file-backed Source.
    SourceHistory {
        /// Path to the file.
        path: std::path::PathBuf,
        /// Source kind (default: inferred from extension).
        #[arg(long, value_parser = ["markdown", "plain_text"])]
        kind: Option<String>,
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Retrieve Episodes by a remembered Marker phrase.
    Retrieve {
        /// The remembered phrase to look up.
        phrase: String,
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Record a derived, provenance-bearing Memory.
    Remember {
        content: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        project_id: Option<String>,
        #[arg(long, default_value_t = 0.8)]
        confidence: f32,
        #[arg(long, default_value_t = 0.5)]
        importance: f32,
        #[arg(long)]
        derived_from: Vec<String>,
        #[arg(long)]
        supersedes: Vec<String>,
        #[arg(long)]
        contradicts: Vec<String>,
        #[arg(long)]
        supports: Vec<String>,
        #[arg(long, default_value = "lucy")]
        agent: String,
        #[arg(long)]
        json: bool,
    },
    /// Recall active Memory records.
    Recall {
        #[arg(long)]
        project_id: Option<String>,
        #[arg(long)]
        phrase: Option<String>,
        #[arg(long)]
        include_inactive: bool,
        #[arg(long)]
        json: bool,
    },
    /// Build a compact working context from active Memory records.
    Context {
        #[arg(long)]
        project_id: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Compile a typed deterministic Context Pack.
    ContextPack {
        query: String,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long, value_delimiter = ',')]
        project_hints: Vec<String>,
        #[arg(long, default_value_t = 10)]
        item_budget: usize,
        #[arg(long, default_value_t = 2048)]
        token_budget: usize,
        #[arg(long)]
        json: bool,
    },
    /// Mark a Memory as superseded while retaining its history.
    MemorySupersede {
        memory_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Record or inspect corrections through the canonical correction surface.
    Correction {
        #[command(subcommand)]
        command: CorrectionCommand,
    },
    /// Ingest one event or an events JSON array into the append-only ledger.
    LedgerIngest {
        path: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Import a validated Basic Memory snapshot as Source evidence and ledger metadata.
    BasicMemoryImport {
        /// Snapshot directory or one notes-*.ndjson shard.
        path: std::path::PathBuf,
        /// Validate and report the snapshot without contacting Lighting.
        #[arg(long)]
        dry_run: bool,
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Export logical records to an engine-independent backup directory.
    Export {
        /// Destination directory for manifest.json and NDJSON files.
        output: std::path::PathBuf,
    },
    /// Restore a logical export into the configured schema-initialised store.
    /// Use an isolated LIGHTING_SURREAL_PATH for recovery drills.
    Restore {
        /// Source directory containing manifest.json and NDJSON files.
        input: std::path::PathBuf,
    },
    /// Convert a Cloudflare D1 export into a native logical export directory.
    ///
    /// Writes exactly the format `lighting restore` accepts. Every row is either
    /// converted, refused with a named reason, or declared incompatible with a
    /// reason; the printed report says which.
    D1Convert {
        /// Source D1 export (.sql).
        input: std::path::PathBuf,
        /// Destination directory for the logical export.
        output: std::path::PathBuf,
        /// Record an operator-held write fence id in the manifest.
        #[arg(long)]
        fence_id: Option<String>,
        /// Fail instead of leaving a partial conversion behind.
        #[arg(long)]
        require_complete: bool,
        /// Also write the conversion report JSON to this path.
        #[arg(long)]
        report: Option<std::path::PathBuf>,
    },
    /// Produce a Codex-ready handoff for a Project.
    ProjectHandoff {
        /// Project ID (UUID).
        project_id: String,
        /// Output the full JSON response only.
        #[arg(long)]
        json: bool,
    },
    /// Record a result file against a Project.
    ProjectRecordResult {
        /// Project ID (UUID).
        project_id: String,
        /// Path to the result file.
        path: std::path::PathBuf,
        /// Result title (default: file name).
        #[arg(long)]
        title: Option<String>,
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Create a new Project.
    ProjectCreate {
        /// Project name.
        name: String,
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// List all Projects.
    ProjectList {
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Add a local file to a Project's handoff context.
    ProjectAddFile {
        /// Project ID (UUID).
        project_id: String,
        /// Path to the file.
        path: std::path::PathBuf,
        /// Source title (default: normalised absolute path).
        #[arg(long)]
        title: Option<String>,
        /// Source kind (default: inferred from extension).
        #[arg(long, value_parser = ["markdown", "plain_text"])]
        kind: Option<String>,
        /// Output JSON only.
        #[arg(long)]
        json: bool,
    },
    /// Manage the Lantern transport bridge.
    #[command(subcommand)]
    Bridge(bridge_github::BridgeSubcommand),
}

async fn serve() -> anyhow::Result<()> {
    let address = service_address()?;
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("failed to bind Lighting to {address}"))?;

    let store_config = StoreConfig::from_env();
    info!(
        config = %serde_json::to_string(&store_config.redacted()).unwrap_or_else(|_| "<redacted>".into()),
        "Connecting to SurrealDB"
    );

    let store = SurrealStore::connect(&store_config)
        .await
        .context("failed to connect to SurrealDB. Ensure it is running on the configured endpoint and the credentials are correct.")?;

    store
        .health_check()
        .await
        .context("SurrealDB health check failed after connecting")?;

    let repo = SurrealSourceRepository::new(store.clone());

    repo.migrate()
        .await
        .context("failed to apply Source schema migration. Verify that the SurrealDB user has permissions to define tables and indexes.")?;

    info!("SurrealDB Source schema migration applied successfully");

    let mp_repo = SurrealMemoryPathRepository::new(store.clone());
    mp_repo
        .migrate()
        .await
        .context("failed to apply memory-path schema migrations. Verify that the SurrealDB user has permissions to define tables and indexes.")?;

    info!("Memory-path schema migrations applied successfully");

    let memory_repo = SurrealMemoryRepository::new(store.clone());
    memory_repo
        .migrate()
        .await
        .context("failed to apply Living Memory schema migration")?;

    info!("Living Memory schema migration applied successfully");

    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to apply source-ledger event schema migration")?;

    info!("Source-ledger event schema migration applied successfully");

    let epistemic_repo = SurrealEpistemicRepository::new(store.clone());
    epistemic_repo
        .migrate()
        .await
        .context("failed to apply canonical epistemic schema migration")?;
    info!("Canonical epistemic schema migration applied successfully");

    let authority_service = lighting_service::AuthorityService::with_store(store.clone());
    authority_service
        .migrate()
        .await
        .context("failed to apply durable authority schema migration")?;
    lighting_store_surreal::SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to apply durable receipt schema migration")?;
    let bridge_intent_repo =
        lighting_store_surreal::SurrealBridgeIntentRepository::new(store.clone());
    bridge_intent_repo
        .migrate()
        .await
        .context("failed to apply durable bridge intent schema migration")?;

    let public_demo = env::var("WARDEN_PUBLIC_DEMO").ok().as_deref() == Some("1");
    let trust_console =
        if !public_demo && env::var("LANTERN_TRUST_CONSOLE").ok().as_deref() == Some("1") {
            Some(
                trust_console::TrustConsole::new(authority_service.clone())
                    .await
                    .context("failed to configure the local Trust Console")?,
            )
        } else {
            None
        };

    let source_repo: Arc<dyn lighting_core::SourceRepository> = Arc::new(repo);
    let mp_repo: Arc<dyn lighting_core::MemoryPathRepository> = Arc::new(mp_repo);
    let memory_repo: Arc<dyn lighting_core::MemoryRepository> = Arc::new(memory_repo);
    let source_service = SourceService::new(Arc::clone(&source_repo));
    let project_service = ProjectService::new(Arc::clone(&mp_repo), Arc::clone(&source_repo));
    let marker_service = MarkerService::new(Arc::clone(&mp_repo));
    let episode_service = EpisodeService::new(Arc::clone(&source_repo), Arc::clone(&mp_repo));
    let association_service = EpisodeAssociationService::new(Arc::clone(&mp_repo));
    let retrieval_service =
        MarkerRetrievalService::new(Arc::clone(&mp_repo), Arc::clone(&source_repo));
    let project_retrieval_service =
        ProjectRetrievalService::new(Arc::clone(&mp_repo), Arc::clone(&source_repo));
    // Native caller identity. Without this wiring the mode exists and does nothing:
    // service.identity() would be None in the deployed service no matter what
    // LIGHTING_AUTH_MODE said, which is worse than not having the boundary at all.
    let identity_mode = lighting_service::identity::IdentityMode::from_env();
    let identity_repo = lighting_store_surreal::SurrealIdentityRepository::new(store.clone());
    identity_repo
        .migrate()
        .await
        .context("failed to initialise the native identity schema")?;
    let identity_service =
        lighting_service::identity::IdentityService::new(identity_repo, identity_mode);
    match identity_mode {
        lighting_service::identity::IdentityMode::Require => {
            info!("Native caller identity: REQUIRE — every guarded route needs a credential");
        }
        lighting_service::identity::IdentityMode::Off => {
            info!(
                "Native caller identity: OFF — credentials are honoured when presented, but not required"
            );
        }
    }
    let memory_service =
        MemoryService::new(Arc::clone(&memory_repo)).with_identity(identity_service.clone());
    let bridge_intent_service =
        lighting_service::BridgeIntentService::new(Arc::new(bridge_intent_repo));
    let ledger_repo = SurrealLedgerRepository::new(store.clone());
    let ledger_service = LedgerService::new(Arc::new(ledger_repo));
    let epistemic_service = lighting_service::EpistemicService::new_with_evidence(
        Arc::new(epistemic_repo),
        Arc::clone(&source_repo),
        Arc::clone(&mp_repo),
    )
    .with_identity(identity_service);
    let join_repository =
        lighting_store_surreal::knockknock_store::SurrealJoinRepository::new(store.clone());
    join_repository
        .migrate()
        .await
        .context("failed to initialise the join admission schema")?;
    let tethers_client = match TethersEngineClient::from_env() {
        Ok(client) => Some(client),
        Err(TethersEngineError::MissingEnginePath) => None,
        Err(error) => {
            return Err(error).context("failed to configure Tethers engine client");
        }
    };
    let server_version = store.server_version().await.ok().flatten();
    let app_state = AppState {
        ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        source_service: Some(source_service),
        project_service: Some(project_service),
        marker_service: Some(marker_service),
        episode_service: Some(episode_service),
        association_service: Some(association_service),
        retrieval_service: Some(retrieval_service),
        project_retrieval_service: Some(project_retrieval_service),
        tethers_client,
        memory_service: Some(memory_service),
        bridge_intent_service: Some(bridge_intent_service),
        ledger_service: Some(ledger_service),
        epistemic_service: Some(epistemic_service),
        join_repository: Some(join_repository),
        authority_service: Some(authority_service),
        dreamer_service: std::env::var("NEBIUS_API_KEY")
            .ok()
            .and_then(|_| lighting_service::NebiusDreamer::from_env().ok())
            .map(|provider| lighting_service::DreamerService::new(std::sync::Arc::new(provider))),
        datastore_mode: Some(store_config.storage.clone()),
        surrealdb_expected_version: EXPECTED_SURREALDB_VERSION,
        surrealdb_observed_version: server_version,
    };
    app_state.mark_ready();

    info!(%address, "Starting Lighting — durable Source storage is ready");

    let mut app = if public_demo {
        info!("Public-demo mode enabled; restricted router only");
        build_public_router(app_state)
    } else {
        build_router(app_state)
    };
    if public_demo {
        app = app.merge(trust_console::public_router(
            trust_console::PublicReplayConsole::new(),
        ));
    } else if let Some(console) = trust_console {
        app = app.merge(trust_console::router(console));
        info!("Local M6 Trust Console enabled at /console");
    }

    let hosted_mount = env::var("LIGHTING_HOSTED_MCP_MOUNT").ok().as_deref() == Some("1");
    let hosted_port = match env::var("LIGHTING_HOSTED_MCP_PORT") {
        Ok(port) => Some(
            port.parse::<u16>()
                .context("invalid LIGHTING_HOSTED_MCP_PORT")?,
        ),
        Err(env::VarError::NotPresent) => None,
        Err(error) => return Err(error).context("invalid LIGHTING_HOSTED_MCP_PORT"),
    };
    if hosted_mount && hosted_port.is_some() {
        bail!("LIGHTING_HOSTED_MCP_MOUNT=1 and LIGHTING_HOSTED_MCP_PORT are mutually exclusive");
    }
    if hosted_mount {
        if public_demo || identity_mode != lighting_service::identity::IdentityMode::Require {
            bail!(
                "LIGHTING_HOSTED_MCP_MOUNT=1 requires WARDEN_PUBLIC_DEMO=0 and LIGHTING_AUTH_MODE=require"
            );
        }
        let hosted = hosted_mcp::router(store).await?;
        app = app.merge(hosted);
        info!(%address, "Hosted MCP mounted on single authenticated listener at /mcp");
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .context("Lighting server failed")?;
    } else if let Some(port) = hosted_port {
        if port == 0
            || public_demo
            || identity_mode != lighting_service::identity::IdentityMode::Require
        {
            bail!("hosted MCP requires a nonzero port and private service in require-auth mode");
        }
        let hosted_listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .context("failed to bind the private hosted MCP listener")?;
        let hosted = hosted_mcp::router(store).await?;
        info!(%port, "Hosted MCP qualification listener enabled on loopback");
        let (stop, mut hosted_stop) = tokio::sync::watch::channel(false);
        let native_stop = async move {
            shutdown_signal().await;
            let _ = stop.send(true);
        };
        let hosted_stop = async move {
            let _ = hosted_stop.wait_for(|stopping| *stopping).await;
        };
        tokio::try_join!(
            async {
                axum::serve(listener, app)
                    .with_graceful_shutdown(native_stop)
                    .await
            },
            async {
                axum::serve(hosted_listener, hosted)
                    .with_graceful_shutdown(hosted_stop)
                    .await
            },
        )
        .context("Lighting servers failed")?;
    } else {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .context("Lighting server failed")?;
    }

    Ok(())
}

async fn export_data(output: std::path::PathBuf) -> anyhow::Result<()> {
    let store_config = StoreConfig::from_env();
    let store = SurrealStore::connect(&store_config)
        .await
        .context("failed to connect to the configured Lantern store")?;
    store
        .initialise_schema()
        .await
        .context("failed to initialise the base Lantern schema")?;
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the Source schema")?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the project/memory-path schema")?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the Living Memory schema")?;
    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the source-ledger event schema")?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the canonical epistemic schema")?;
    lighting_store_surreal::SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the authority schema")?;
    lighting_store_surreal::SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the receipt schema")?;
    let summary: ExportSummary = store
        .export_to(&output)
        .await
        .context("failed to export Lantern records")?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

async fn restore_data(input: std::path::PathBuf) -> anyhow::Result<()> {
    let store_config = StoreConfig::from_env();
    let store = SurrealStore::connect(&store_config)
        .await
        .context("failed to connect to the configured Lantern store")?;
    // Verify the input export — format, schema version, content hash, and
    // every record — BEFORE any target schema or DDL mutation, so a corrupt,
    // truncated, or newer-than-native input fails without touching the
    // target. Absent schema_version is refused fail-closed rather than
    // assumed (the previous `if let Some` gate accepted version-less exports
    // silently). This no-mutation claim is scoped to THIS input gate: later
    // refusals inside restore_from (for example a role-less principal)
    // guarantee no data is written but run after the DDL below.
    let export_version = SurrealStore::verify_export_directory(&input)
        .await
        .context(
            "export verification failed BEFORE any target schema or DDL mutation \
             (bad format, newer schema, content-hash mismatch, or unreadable records)",
        )?;
    if export_version.is_none() {
        bail!(
            "refusing to restore: export manifest has no schema_version; refusing rather \
             than assuming one (no target schema or data was modified)"
        );
    }
    store
        .initialise_schema()
        .await
        .context("failed to initialise the base Lantern schema")?;
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the Source schema")?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the project/memory-path schema")?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the Living Memory schema")?;
    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the source-ledger event schema")?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the canonical epistemic schema")?;
    lighting_store_surreal::SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the authority schema")?;
    lighting_store_surreal::SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the receipt schema")?;
    // A legitimate restore writes identity and bridge rows, so their schema
    // must exist first: the restore path runs the FULL canonical chain, not
    // the export path's subset (export must not mutate a healthy database).
    lighting_store_surreal::SurrealBridgeIntentRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the bridge intent schema")?;
    lighting_store_surreal::SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await
        .context("failed to initialise the native identity schema")?;
    let summary = store
        .restore_from(&input)
        .await
        .context("failed to restore Lantern records")?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

async fn d1_convert(
    input: std::path::PathBuf,
    output: std::path::PathBuf,
    fence_id: Option<String>,
    require_complete: bool,
    report_path: Option<std::path::PathBuf>,
) -> anyhow::Result<()> {
    let (outcome, summary) =
        lighting_migrate::convert_d1_file_to_logical_export(&input, &output, fence_id.as_deref())
            .await
            .context("failed to convert the D1 export")?;

    // The report is written before any failure decision, so a refused conversion
    // still leaves the evidence that explains the refusal.
    let report = serde_json::to_value(&outcome.report)?;
    if let Some(path) = &report_path {
        tokio::fs::write(path, serde_json::to_vec_pretty(&report)?)
            .await
            .with_context(|| {
                format!(
                    "failed to write the conversion report to {}",
                    path.display()
                )
            })?;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "export": summary,
            "complete": outcome.is_complete(),
            "has_warnings": outcome.has_warnings(),
            "conversion": report,
        }))?
    );

    if require_complete && !outcome.is_complete() {
        anyhow::bail!(
            "conversion incomplete: {} row(s) refused; see the printed report for reasons",
            outcome.report.rows_refused
        );
    }
    Ok(())
}

async fn doctor(json_output: bool) -> anyhow::Result<()> {
    let config = StoreConfig::from_env();
    let mut report = serde_json::json!({
        "lantern_version": env!("CARGO_PKG_VERSION"),
        "rust_toolchain": "1.98.1",
        "edition": "2024",
        "expected_surrealdb": EXPECTED_SURREALDB_VERSION,
        "qualified_surrealdb_versions": QUALIFIED_SURREALDB_VERSIONS,
        "storage": config.storage,
        "endpoint": config.endpoint,
        "namespace": config.namespace,
        "database": config.database,
        "schema_version_expected": lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION,
        "database_connection": "not_checked",
        "health": "not_checked",
        "server_version": serde_json::Value::Null,
        "schema_version": serde_json::Value::Null,
        "status": "UNKNOWN"
    });

    if let Err(error) = config.validate() {
        report["status"] = serde_json::Value::String("INVALID_CONFIGURATION".to_owned());
        report["error"] = serde_json::Value::String(error.to_string());
        print_doctor_report(json_output, &report)?;
        bail!("Lighting doctor found invalid configuration: {error}");
    }

    let store = match SurrealStore::connect(&config).await {
        Ok(store) => store,
        Err(error) => {
            let detail = error.to_string();
            // A locked embedded store is the common local failure, and the raw
            // OS error ("os error 33") does not name the cause. Say what it is.
            let locked =
                detail.contains("os error 33") || detail.contains("another process has locked");
            report["status"] = serde_json::Value::String("UNAVAILABLE".to_owned());
            report["error"] = serde_json::Value::String(detail.clone());
            if locked {
                let hint = format!(
                    "the embedded SurrealKV store at {} is locked by another process — \
                     a running Lighting service or doctor is probably using it; stop that \
                     process, or point LIGHTING_SURREAL_PATH at a different store",
                    config.path.display()
                );
                report["lock_hint"] = serde_json::Value::String(hint.clone());
                print_doctor_report(json_output, &report)?;
                bail!(
                    "Lighting doctor could not open the embedded store: {hint}. Underlying error: {detail}"
                );
            }
            print_doctor_report(json_output, &report)?;
            bail!("Lighting doctor could not connect to SurrealDB: {detail}");
        }
    };
    report["database_connection"] = serde_json::Value::String("connected".to_owned());

    if let Err(error) = store.health_check().await {
        report["status"] = serde_json::Value::String("UNHEALTHY".to_owned());
        report["error"] = serde_json::Value::String(error.to_string());
        print_doctor_report(json_output, &report)?;
        bail!("Lighting doctor health check failed: {error}");
    }
    report["health"] = serde_json::Value::String("ok".to_owned());

    let server_version = store.server_version().await?;
    let schema_version = match store.schema_version().await {
        Ok(version) => version,
        Err(error) => {
            let detail = error.to_string();
            let uninitialised = detail.contains("'__lighting_schema' does not exist")
                || detail.contains("__lighting_schema");
            report["status"] = serde_json::Value::String("UNINITIALISED".to_owned());
            report["error"] = serde_json::Value::String(detail.clone());
            if uninitialised {
                let hint = format!(
                    "the store at {} has no Lantern schema yet — start `lighting serve` \
                     once (or the documented migration step) to initialise it, then re-run doctor",
                    config.path.display()
                );
                report["schema_hint"] = serde_json::Value::String(hint.clone());
                print_doctor_report(json_output, &report)?;
                bail!(
                    "Lighting doctor found an uninitialised store: {hint}. Underlying error: {detail}"
                );
            }
            print_doctor_report(json_output, &report)?;
            bail!("Lighting doctor could not read the schema version: {detail}");
        }
    };
    report["server_version"] = server_version
        .clone()
        .map(serde_json::Value::String)
        .unwrap_or(serde_json::Value::Null);
    report["schema_version"] = schema_version
        .map(serde_json::Value::from)
        .unwrap_or(serde_json::Value::Null);
    let server_matches = server_version
        .as_deref()
        .is_some_and(is_qualified_surrealdb_version);
    let native = lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION;
    let missing_canonical_tables = store.missing_canonical_tables().await?;
    let missing_canonical_indexes = store.missing_canonical_indexes().await?;
    let canonical_complete =
        missing_canonical_tables.is_empty() && missing_canonical_indexes.is_empty();
    let schema_state = match schema_version {
        Some(version) if version > native => "future",
        Some(version) if version == native && canonical_complete => "full",
        Some(_) => "partial",
        None => "unknown",
    };
    report["canonical_schema_complete"] = serde_json::Value::Bool(canonical_complete);
    if !missing_canonical_tables.is_empty() {
        report["missing_canonical_tables"] = serde_json::json!(missing_canonical_tables);
    }
    if !missing_canonical_indexes.is_empty() {
        let formatted: Vec<String> = missing_canonical_indexes
            .iter()
            .map(|(table, index)| format!("{table}.{index}"))
            .collect();
        report["missing_canonical_indexes"] = serde_json::json!(formatted);
    }
    report["schema_state"] = serde_json::Value::String(schema_state.to_owned());
    let schema_supported = matches!(schema_state, "full" | "partial");
    report["status"] = serde_json::Value::String(
        if !server_matches {
            "WARNING"
        } else if schema_state == "full" {
            "OK"
        } else if schema_supported {
            "PARTIAL"
        } else {
            "WARNING"
        }
        .to_owned(),
    );
    print_doctor_report(json_output, &report)?;

    // Supported states (full, partial) exit successfully; a future-version or
    // marker-less store is not this build's to interpret and fails closed.
    if server_matches && schema_supported {
        Ok(())
    } else {
        bail!("Lighting doctor found an unsupported or incomplete development baseline")
    }
}

fn print_doctor_report(json_output: bool, report: &serde_json::Value) -> anyhow::Result<()> {
    if json_output {
        println!("{}", serde_json::to_string_pretty(report)?);
        return Ok(());
    }
    let object = report
        .as_object()
        .context("doctor report must be a JSON object")?;
    for (key, value) in object {
        println!("{key}: {}", value.as_str().unwrap_or(&value.to_string()));
    }
    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn service_address() -> anyhow::Result<SocketAddr> {
    let host = env::var("LIGHTING_HOST").unwrap_or_else(|_| DEFAULT_HOST.to_owned());
    let port = match env::var("LIGHTING_PORT") {
        Ok(value) => value
            .parse::<u16>()
            .with_context(|| format!("LIGHTING_PORT must be a valid TCP port, got {value}"))?,
        Err(_) => DEFAULT_PORT,
    };

    let public_container_bind =
        env::var("WARDEN_PUBLIC_DEMO").ok().as_deref() == Some("1") && host == "0.0.0.0";
    let authenticated_container_bind = env::var("LIGHTING_ALLOW_NON_LOOPBACK_AUTH").ok().as_deref()
        == Some("1")
        && host == "0.0.0.0"
        && env::var("WARDEN_PUBLIC_DEMO").ok().as_deref() != Some("1")
        && env::var("LIGHTING_AUTH_MODE")
            .ok()
            .is_some_and(|mode| mode.trim().eq_ignore_ascii_case("require"));
    if host != "127.0.0.1"
        && host != "localhost"
        && !public_container_bind
        && !authenticated_container_bind
    {
        bail!(
            "Lighting supports localhost binding, or 0.0.0.0 only in WARDEN_PUBLIC_DEMO=1 or LIGHTING_ALLOW_NON_LOOPBACK_AUTH=1 with LIGHTING_AUTH_MODE=require"
        );
    }

    format!("{host}:{port}")
        .parse()
        .with_context(|| format!("failed to parse Lighting bind address {host}:{port}"))
}

async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "Failed to listen for shutdown signal");
    }
}

#[cfg(test)]
mod tests {
    use super::is_qualified_surrealdb_version;

    #[test]
    fn surrealdb_version_allowlist_is_exact() {
        assert!(is_qualified_surrealdb_version("4.0.1"));
        assert!(is_qualified_surrealdb_version("4.0.2"));
        assert!(is_qualified_surrealdb_version("surrealdb-4.0.1"));
        assert!(is_qualified_surrealdb_version("surrealdb-4.0.2"));
        assert!(!is_qualified_surrealdb_version("4.0.3"));
        assert!(!is_qualified_surrealdb_version("4.0.10"));
        assert!(!is_qualified_surrealdb_version("4.0.1-beta"));
        assert!(!is_qualified_surrealdb_version("3.0.0"));
        assert!(!is_qualified_surrealdb_version(""));
    }
}
