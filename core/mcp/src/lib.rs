pub mod args;
pub mod events;
mod libmcp;
mod notifier;
pub mod service;
mod state_path;
mod server;

pub use args::{CliError, Command, ServerOptions, USAGE, help_text, parse_args, version_text};
pub use notifier::{EventSink, NotificationSource, Notifier, PublishOutcome, ReplayPlan};
pub use server::{Server, run};
pub use service::{
    INSTANCE_NAME, PATH_TXT_KEY, PATH_TXT_VALUE, SERVICE_HOST_NAME, SERVICE_TYPE,
    VERSION_TXT_KEY, VERSION_TXT_VALUE, mdns_txt_json,
};
pub use state_path::{
    APP_DIR, METRICS_LOG_FILE, SCHEDULER_FILE, STATE_LOG_ENV, STATE_LOG_FILE, StatePaths,
    resolve_paths,
};
