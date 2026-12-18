//! Host-bound headless CLI wrapper delegating to `kivio_remote::kivio_link::cli`.

use std::path::PathBuf;
use std::process::ExitCode;

pub use kivio_remote::kivio_link::cli::*;

pub fn prepare_headless_up(
    opts: &UpOptions,
) -> Result<
    (
        PathBuf,
        super::ownership::ServerOwnershipGuard,
        crate::remote_web::types::RemoteWebConfig,
    ),
    (ExitCode, String),
> {
    crate::remote_web::ensure_outbound_network();
    kivio_remote::kivio_link::cli::prepare_headless_up_with(opts, crate::app_data::app_data_dir)
}

pub fn run_headless_command(cmd: HeadlessCliCommand) -> ExitCode {
    crate::remote_web::ensure_outbound_network();
    kivio_remote::kivio_link::cli::run_headless_command_with(
        cmd,
        crate::app_data::app_data_dir,
        crate::run_headless_daemon,
    )
}
