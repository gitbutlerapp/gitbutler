#![cfg_attr(
    all(windows, not(test), not(debug_assertions)),
    windows_subsystem = "windows"
)]
// FIXME(qix-): Stuff we want to fix but don't have a lot of time for.
// FIXME(qix-): PRs welcome!
#![allow(
    clippy::used_underscore_binding,
    clippy::module_name_repetitions,
    clippy::struct_field_names,
    clippy::too_many_lines
)]

use anyhow::{Context, bail};
use but_api::{
    azure, bitbucket, branch, commit, diff, github, gitlab, land, legacy, open, platform, resolve,
    workspace, worktrees,
};
use but_settings::AppSettingsWithDiskSync;
use gitbutler_tauri::{
    WindowState, askpass, csp::csp_with_extras, env, logs, menu, projects, settings, zip,
};
use tauri::{Emitter, Manager, generate_context};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_log::{Target, TargetKind};

fn main() -> anyhow::Result<()> {
    // The native client relaunches this as the web app when its window can't open, and to
    // install an update. Both are taken out of the environment, which the relaunches after
    // them pass on: the web app's after installing, and the Windows installer's once done.
    #[cfg(feature = "builtin-gpui")]
    let web_once = std::env::var_os(but_gpui::WEB_APP_ONCE).is_some();
    #[cfg(feature = "builtin-gpui")]
    let install_update = std::env::var_os(but_gpui::INSTALL_UPDATE);
    #[cfg(feature = "builtin-gpui")]
    // SAFETY: first thing in `main`, before any other thread could read the environment.
    unsafe {
        std::env::remove_var(but_gpui::WEB_APP_ONCE);
        std::env::remove_var(but_gpui::INSTALL_UPDATE);
    };
    but_api::panic_capture::install_panic_hook();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    #[cfg(feature = "builtin-but")]
    {
        if but::is_executed_as_but()? {
            but_askpass::disable();
            return runtime.block_on(but::handle_args(std::env::args_os()));
        }
    }
    let performance_logging = std::env::var_os("GITBUTLER_PERFORMANCE_LOG").is_some();
    let tauri_debug_logging = std::env::var_os("GITBUTLER_TAURI_DEBUG_LOG").is_some();

    let mut tauri_context = generate_context!();
    #[cfg(feature = "builtin-gpui")]
    if let Some(client_version) = install_update {
        return install_update_for_gpui(tauri_context, client_version);
    }
    but_secret::secret::set_application_namespace(&tauri_context.config().identifier);

    // Set the macOS notification bundle ID so notifications appear as GitButler.
    #[cfg(target_os = "macos")]
    {
        if let Err(e) = notify_rust::set_application(&tauri_context.config().identifier) {
            tracing::warn!(error = %e, "Failed to set notification application");
        }
    }

    let config_dir = but_path::app_config_dir().expect("missing config dir");
    std::fs::create_dir_all(&config_dir).expect("failed to create config dir");
    let custom_settings = cfg!(feature = "packaged-but-distribution")
        .then(but_settings::customization::packaged_but_binary);
    // While it serves a function, this behavior is sub-optimal. The proper solution is to decouple:
    // - Checking for updates from
    // - Performing an update
    // This way people can be informed that there is an update even if self-updating is not possible (i.e. installed via package manager).
    let custom_settings = if cfg!(feature = "disable-auto-updates") {
        but_settings::customization::merge_two(
            but_settings::customization::disable_auto_update_checks(),
            custom_settings,
        )
        .into()
    } else {
        custom_settings
    };
    // The CLI writes the settings file too, so having one doesn't mean the app has run before.
    #[cfg(feature = "builtin-gpui")]
    let first_launch = !but_settings::AppSettings::default_settings_path(&config_dir).exists()
        || !desktop_app_has_run();
    let mut app_settings =
        AppSettingsWithDiskSync::new_with_customization(config_dir, custom_settings)
            .expect("failed to create app settings");
    // New users start in the native client. The choice is saved, so turning it off later stays
    // off. Users who had settings from an older version are not new.
    #[cfg(feature = "builtin-gpui")]
    if first_launch && !app_settings.get()?.telemetry.migrated_from_legacy {
        app_settings.update_feature_flags(but_settings::api::FeatureFlagsUpdate {
            gpui: Some(true),
            ..Default::default()
        })?;
    }

    // The native client, on the same settings, accounts and keychain entries. It owns the main
    // thread until it quits, so it starts here, before Tauri does.
    #[cfg(feature = "builtin-gpui")]
    if !web_once
        && (std::env::args_os().any(|arg| arg == "--gpui")
            || app_settings.get()?.feature_flags.gpui)
    {
        // Into the web app's log folder, so the setup below is logged too.
        but_gpui::init_logging();
        // As the web app's setup does: hooks and signing need the PATH and the like of the
        // user's shell, which an app opened from the Dock or Finder doesn't have.
        #[cfg(target_os = "macos")]
        but_api::legacy::cli::auto_fix_broken_but_cli_symlink();
        inherit_interactive_login_shell_environment_if_not_launched_from_terminal();
        // It asks the web app's update feed, as often as the web app would, and installs what
        // it offers with a run of this binary, `install_update_for_gpui`.
        use tauri::utils::{config::BundleType, platform::bundle_type};
        #[allow(deprecated)]
        let interval = app_settings.get()?.ui.check_for_updates_interval_in_seconds;
        but_gpui::run(Some(but_gpui::Embedded {
            version: tauri_context.package_info().version.to_string(),
            update_feed: (interval > 0)
                .then(|| update_feed(&tauri_context))
                .flatten(),
            check_every: std::time::Duration::from_secs(interval),
            manual_install: matches!(bundle_type(), Some(BundleType::Deb | BundleType::Rpm)),
        }));
        return Ok(());
    }

    if let Ok(updated_csp) = csp_with_extras(
        tauri_context.config().app.security.csp.as_ref().cloned(),
        &app_settings,
    ) {
        tauri_context.config_mut().app.security.csp = updated_csp;
    };

    if let Some(project_to_open) =
        std::env::var_os("GITBUTLER_PROJECT_DIR").map(std::path::PathBuf::from)
    {
        bail!(
            "GUI says: how do we tell the frontend to open: {}? \
               We could figure out the project-ID while that's important, and pass it along somehow",
            project_to_open.display()
        );
    }
    let (app_data_dir, app_cache_dir, app_log_dir) = (
        but_path::app_data_dir()?,
        but_path::app_cache_dir()?,
        but_path::app_log_dir()?,
    );
    std::fs::create_dir_all(&app_data_dir).context("failed to create app data dir")?;
    std::fs::create_dir_all(&app_cache_dir).context("failed to create app cache dir")?;
    std::fs::create_dir_all(&app_log_dir).context("failed to create app log dir")?;

    let tokio_debug = matches!(std::env::var("GITBUTLER_TOKIO_DEBUG").as_deref(), Ok("1"));
    runtime.block_on(async {
        tauri::async_runtime::set(tokio::runtime::Handle::current());

        let log = tauri_plugin_log::Builder::default()
            .target(Target::new(TargetKind::LogDir {
                file_name: Some("ui-logs".to_string()),
            }))
            .level(if tauri_debug_logging {
                tauri_plugin_log::log::LevelFilter::Debug
            } else {
                tauri_plugin_log::log::LevelFilter::Error
            });

        let builder = tauri::Builder::default()
            .setup(move |tauri_app| {
                let window = gitbutler_tauri::window::create(
                    tauri_app.handle(),
                    "main",
                    "index.html".into(),
                )
                .expect("Failed to create window");

                // TODO(mtsgrd): Is there a better way to disable devtools in E2E tests?
                #[cfg(debug_assertions)]
                if tauri_app.config().product_name.as_deref() != Some("GitButler Test") {
                    window.open_devtools();
                }

                let app_handle = tauri_app.handle();

                logs::init(app_handle, &app_log_dir, performance_logging, tokio_debug);
                but_api::fd_limit::raise_soft_limit();

                #[cfg(target_os = "macos")]
                but_api::legacy::cli::auto_fix_broken_but_cli_symlink();
                inherit_interactive_login_shell_environment_if_not_launched_from_terminal();
                migrate_projects().ok();

                tracing::info!(
                    "system git executable for fetch/push: {git:?}",
                    git = gix::path::env::exe_invocation(),
                );
                if cfg!(windows) {
                    tracing::info!("system git bash: {bash:?}", bash = gix::path::env::shell());
                } else {
                    tracing::info!("SHELL env: {var:?}", var = std::env::var_os("SHELL"));
                }

                but_askpass::init({
                    let handle = app_handle.clone();
                    move |event| {
                        handle
                            .emit("git_prompt", event)
                            .expect("tauri event emission doesn't fail in practice")
                    }
                });


                tracing::info!(version = %app_handle.package_info().version,
                                   name = %app_handle.package_info().name, "starting app");

                app_handle.manage(WindowState::new(app_handle.clone()));

                app_settings.watch_in_background({
                    let app_handle = app_handle.clone();
                    move |app_settings| {
                        gitbutler_tauri::ChangeForFrontend::from(app_settings).send(&app_handle)
                    }
                })?;

                let archival = but_feedback::Archival {
                    cache_dir: app_cache_dir.clone(),
                    logs_dir: app_log_dir.clone(),
                };
                app_handle.manage(archival);
                app_handle.manage(app_settings);

                tauri_app.on_menu_event(move |handle, event| {
                    let target_window = handle
                        .webview_windows()
                        .into_values()
                        .find(|webview| webview.is_focused().unwrap_or(false))
                        .or_else(|| handle.get_webview_window("main"));

                    if let Some(webview) = target_window {
                        menu::handle_event(&webview, &event);
                    } else {
                        tracing::warn!(
                            menu_event = %event.id().as_ref(),
                            "no webview window available to handle menu event"
                        );
                    }
                });

                let app_handle_for_deep_link = app_handle.clone();
                app_handle.deep_link().on_open_url(move |_| {
                    if let Some(window) = app_handle_for_deep_link.get_window("main") {
                        let _ = window.unminimize();
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                });
                Ok(())
            })
            .plugin(tauri_plugin_single_instance::init(|_, _, _| {}))
            .plugin(tauri_plugin_shell::init())
            .plugin(tauri_plugin_os::init())
            .plugin(tauri_plugin_process::init())
            .plugin(tauri_plugin_deep_link::init())
            .plugin(tauri_plugin_updater::Builder::new().build())
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_fs::init())
            .plugin(tauri_plugin_clipboard_manager::init())
            .plugin(tauri_plugin_store::Builder::default().build())
            .plugin(log.build())
            .invoke_handler(tauri::generate_handler![
                github::tauri_init_github_device_oauth::init_github_device_oauth,
                github::tauri_check_github_auth_status::check_github_auth_status,
                github::tauri_store_github_pat::store_github_pat,
                github::tauri_store_github_enterprise_pat::store_github_enterprise_pat,
                github::tauri_get_gh_user::get_gh_user,
                github::tauri_forget_github_account::forget_github_account,
                github::tauri_list_known_github_accounts::list_known_github_accounts,
                github::tauri_clear_all_github_tokens::clear_all_github_tokens,
                gitlab::tauri_store_gitlab_pat::store_gitlab_pat,
                gitlab::tauri_store_gitlab_selfhosted_pat::store_gitlab_selfhosted_pat,
                gitlab::tauri_get_gl_user::get_gl_user,
                gitlab::tauri_forget_gitlab_account::forget_gitlab_account,
                gitlab::tauri_list_known_gitlab_accounts::list_known_gitlab_accounts,
                gitlab::tauri_clear_all_gitlab_tokens::clear_all_gitlab_tokens,
                bitbucket::tauri_store_bitbucket_api_token::store_bitbucket_api_token,
                bitbucket::tauri_get_bb_user::get_bb_user,
                bitbucket::tauri_forget_bitbucket_account::forget_bitbucket_account,
                bitbucket::tauri_list_known_bitbucket_accounts::list_known_bitbucket_accounts,
                bitbucket::tauri_clear_all_bitbucket_tokens::clear_all_bitbucket_tokens,
                bitbucket::tauri_check_bitbucket_credentials::check_bitbucket_credentials,
                azure::tauri_store_azure_pat::store_azure_pat,
                azure::tauri_azure_auth_methods::azure_auth_methods,
                azure::tauri_sign_in_azure_with_git_credential_manager::sign_in_azure_with_git_credential_manager,
                azure::tauri_sign_in_azure_with_cli::sign_in_azure_with_cli,
                azure::tauri_get_azure_user::get_azure_user,
                azure::tauri_forget_azure_account::forget_azure_account,
                azure::tauri_list_known_azure_accounts::list_known_azure_accounts,
                azure::tauri_clear_all_azure_tokens::clear_all_azure_tokens,
                azure::tauri_check_azure_credentials::check_azure_credentials,
                diff::tauri_commit_details::commit_details,
                diff::tauri_commit_details_with_line_stats::commit_details_with_line_stats,
                workspace::tauri_get_workspace::get_workspace,
                workspace::tauri_set_target_ref_and_init_project::set_target_ref_and_init_project,
                workspace::tauri_resolve_worktree_conflicts::resolve_worktree_conflicts,
                but_api::branch::tauri_branch_diff::branch_diff,
                but_api::branch::tauri_move_branch::move_branch,
                but_api::branch::tauri_tear_off_branch::tear_off_branch,
                but_api::branch::tauri_branch_remove::branch_remove,
                but_api::branch::tauri_branch_create::branch_create,
                but_api::branch::tauri_branch_rename::branch_rename,
                but_api::branch::tauri_branch_name_segment::branch_name_segment,
                but_api::branch::tauri_branch_canned_name::branch_canned_name,
                but_api::target_commits::tauri_workspace_target_commits::workspace_target_commits,
                legacy::git::tauri_git_remote_branches::git_remote_branches,
                but_api::branch::tauri_branch_list::branch_list,
                legacy::git::tauri_delete_all_data::delete_all_data,
                legacy::git::tauri_git_set_global_config::git_set_global_config,
                legacy::git::tauri_git_remove_global_config::git_remove_global_config,
                legacy::git::tauri_git_get_global_config::git_get_global_config,
                legacy::git::tauri_git_test_push::git_test_push,
                legacy::git::tauri_git_test_fetch::git_test_fetch,
                legacy::git::tauri_git_index_size::git_index_size,
                legacy::users::tauri_set_user::set_user,
                legacy::users::tauri_delete_user::delete_user,
                legacy::users::tauri_get_user::get_user,
                legacy::users::tauri_get_login_token::get_login_token,
                legacy::users::tauri_login_with_token::login_with_token,
                legacy::users::tauri_get_user_profile::get_user_profile,
                legacy::users::tauri_update_user_profile::update_user_profile,
                legacy::projects::tauri_add_project::add_project,
                legacy::projects::tauri_add_project_best_effort::add_project_best_effort,
                legacy::projects::tauri_get_project::get_project,
                legacy::projects::tauri_update_project::update_project,
                legacy::projects::tauri_delete_project::delete_project,
                legacy::projects::tauri_is_gerrit::is_gerrit,
                legacy::repo::tauri_check_signing_settings::check_signing_settings,
                legacy::repo::tauri_git_clone_repository::git_clone_repository,
                legacy::repo::tauri_get_workspace_file::get_workspace_file,
                legacy::repo::tauri_get_blob_file::get_blob_file,
                legacy::repo::tauri_pre_commit_hook_diffspecs::pre_commit_hook_diffspecs,
                legacy::repo::tauri_post_commit_hook::post_commit_hook,
                legacy::repo::tauri_message_hook::message_hook,
                legacy::virtual_branches::tauri_get_base_branch_data::get_base_branch_data,
                legacy::virtual_branches::tauri_switch_back_to_workspace::switch_back_to_workspace,
                legacy::virtual_branches::tauri_update_stack_order::update_stack_order,
                legacy::virtual_branches::tauri_unapply_stack::unapply_stack,
                legacy::virtual_branches::tauri_list_branches::list_branches,
                legacy::virtual_branches::tauri_get_branch_listing_details::get_branch_listing_details,
                legacy::virtual_branches::tauri_fetch_from_remotes::fetch_from_remotes,
                legacy::virtual_branches::tauri_normalize_branch_name::normalize_branch_name,
                branch::tauri_apply::apply,
                branch::tauri_get_initial_branch_integration::get_initial_branch_integration,
                branch::tauri_apply_branch_integration::apply_branch_integration,
                legacy::secret::tauri_secret_get_global::secret_get_global,
                legacy::secret::tauri_secret_set_global::secret_set_global,
                legacy::secret::tauri_secret_delete_global::secret_delete_global,
                legacy::oplog::tauri_list_snapshots::list_snapshots,
                legacy::oplog::tauri_create_snapshot::create_snapshot,
                legacy::oplog::tauri_restore_snapshot::restore_snapshot,
                legacy::oplog::tauri_snapshot_diff::snapshot_diff,
                legacy::config::tauri_get_gb_config::get_gb_config,
                legacy::config::tauri_set_gb_config::set_gb_config,
                legacy::config::tauri_store_author_globally_if_unset::store_author_globally_if_unset,
                legacy::config::tauri_get_author_info::get_author_info,
                legacy::modes::tauri_operating_mode::operating_mode,
                legacy::modes::tauri_enter_edit_mode::enter_edit_mode,
                legacy::modes::tauri_save_edit_and_return_to_workspace::save_edit_and_return_to_workspace,
                legacy::modes::tauri_abort_edit_and_return_to_workspace::abort_edit_and_return_to_workspace,
                legacy::modes::tauri_edit_initial_index_state::edit_initial_index_state,
                legacy::modes::tauri_edit_changes_from_initial::edit_changes_from_initial,
                open::tauri_open_url::open_url,
                open::tauri_open_in_terminal::open_in_terminal,
                open::tauri_show_in_finder::show_in_finder,
                open::tauri_workdir_path::workdir_path,
                open::terminal::tauri_get_terminal_options_for_platform::get_terminal_options_for_platform,
                open::terminal::tauri_get_recommended_terminal_for_platform::get_recommended_terminal_for_platform,
                legacy::forge::tauri_pr_templates::pr_templates,
                legacy::forge::tauri_pr_template::pr_template,
                legacy::forge::tauri_forge_provider::forge_provider,
                legacy::forge::tauri_forge_info::forge_info,
                legacy::forge::tauri_forge_compare_branch_url::forge_compare_branch_url,
                legacy::forge::tauri_list_reviews::list_reviews,
                legacy::forge::tauri_review_apply::review_apply,
                legacy::forge::tauri_get_review::get_review,
                legacy::forge::tauri_get_review_merge_status::get_review_merge_status,
                legacy::forge::tauri_get_review_base_repo_url::get_review_base_repo_url,
                legacy::forge::tauri_get_repo_info::get_repo_info,
                legacy::forge::tauri_update_review::update_review,
                legacy::forge::tauri_list_ci_checks::list_ci_checks,
                legacy::forge::tauri_publish_review::publish_review,
                legacy::forge::tauri_merge_review::merge_review,
                legacy::forge::tauri_set_review_auto_merge::set_review_auto_merge,
                legacy::forge::tauri_set_review_draftiness::set_review_draftiness,
                legacy::forge::tauri_update_review_footers::update_review_footers,
                legacy::cli::tauri_install_cli::install_cli,
                legacy::cli::tauri_cli_path::cli_path,
                legacy::workspace::tauri_head_info::head_info,
                legacy::workspace::tauri_branch_details::branch_details,
                legacy::workspace::tauri_discard_worktree_changes::discard_worktree_changes,
                legacy::workspace::tauri_stash_into_branch::stash_into_branch,
                legacy::workspace::tauri_workspace_branch_and_ancestors_push::workspace_branch_and_ancestors_push,
                legacy::absorb::tauri_absorb::absorb,
                legacy::absorb::tauri_absorption_plan::absorption_plan,
                diff::tauri_changes_in_worktree::changes_in_worktree,
                diff::tauri_tree_change_diffs::tree_change_diffs,
                diff::tauri_tree_change_diffs_from_source::tree_change_diffs_from_source,
                diff::tauri_assign_hunk::assign_hunk,
                worktrees::tauri_worktrees_list::worktrees_list,
                worktrees::tauri_worktree_set_archived::worktree_set_archived,
                worktrees::tauri_worktree_remove::worktree_remove,
                worktrees::tauri_worktree_new::worktree_new,
                #[cfg(unix)]
                legacy::workspace::tauri_show_graph_svg::show_graph_svg,
                askpass::submit_prompt_response,
                projects::list_projects,
                projects::server_capabilities,
                projects::set_project_active,
                projects::open_project_in_window,
                zip::get_logs_archive_path,
                zip::get_project_archive_path,
                zip::get_anonymous_graph_path,
                settings::get_app_settings,
                settings::update_onboarding_complete,
                settings::update_telemetry,
                settings::update_feature_flags,
                settings::update_telemetry_distinct_id,
                settings::update_fetch,
                settings::update_reviews,
                settings::update_ui,
                // Debug-only - not for production!
                #[cfg(debug_assertions)]
                env::env_vars,
                commit::reword::tauri_commit_reword::commit_reword,
                commit::insert_blank::tauri_commit_insert_blank::commit_insert_blank,
                commit::create::tauri_commit_create::commit_create,
                commit::amend::tauri_commit_amend::commit_amend,
                commit::cherry_pick::tauri_commit_cherry_pick::commit_cherry_pick,
                commit::move_commit::tauri_commit_move::commit_move,
                commit::move_changes::tauri_commit_move_changes_between::commit_move_changes_between,
                commit::squash::tauri_commit_squash::commit_squash,
                commit::uncommit::tauri_commit_uncommit_changes::commit_uncommit_changes,
                commit::uncommit::tauri_commit_uncommit_changes_from_commits::commit_uncommit_changes_from_commits,
                commit::uncommit::tauri_commit_uncommit::commit_uncommit,
                workspace::tauri_workspace_integrate_upstream::workspace_integrate_upstream,
                workspace::tauri_workspace_fetch_from_remotes::workspace_fetch_from_remotes,
                workspace::tauri_workspace_fetch_status::workspace_fetch_status,
                land::tauri_branch_land::branch_land,
                resolve::tauri_resolve_commit_conflicts_ai::resolve_commit_conflicts_ai,
                resolve::tauri_commit_conflicts::commit_conflicts,
                resolve::tauri_resolve_commit_conflict_hunks::resolve_commit_conflict_hunks,
                platform::tauri_build_type::build_type,
            ])
            .menu(menu::build)
            .on_window_event(|window, event| match event {
                #[cfg(target_os = "macos")]
                tauri::WindowEvent::CloseRequested { .. } => {
                    let app_handle = window.app_handle();
                    if app_handle.windows().len() == 1 {
                        app_handle.cleanup_before_exit();
                        app_handle.exit(0);
                    }
                }
                tauri::WindowEvent::Destroyed => {
                    window
                        .app_handle()
                        .state::<WindowState>()
                        .remove(window.label());
                }
                _ => {}
            });

        #[cfg(not(target_os = "linux"))]
        let builder = builder.plugin(tauri_plugin_window_state::Builder::default().build());

        builder
            .build(tauri_context)
            .expect("Failed to build tauri app")
            .run(|_app_handle, _event| {});
    });
    Ok(())
}

/// read all objects, migrate them, and write them back if there was a migration.
fn migrate_projects() -> anyhow::Result<()> {
    for mut project in gitbutler_project::dangerously_list_projects_without_migration()? {
        if let Ok(true) = project.migrate() {
            let (title, git_dir) = (project.title.clone(), project.git_dir().to_owned());
            if let Err(err) = gitbutler_project::update(project.into()) {
                tracing::warn!(
                    "Failed to store migrated project {} at {}: {err}",
                    title,
                    git_dir.display()
                );
            } else {
                tracing::info!("Migrated project {} at {}", title, git_dir.display());
            }
        }
    }
    Ok(())
}

/// Launch a shell as interactive login shell, similar to what a login terminal would do if we are not already in a terminal.
///
/// That way, each process launched by the backend will act similar to what users would get in their terminal,
/// something vital to act more similar to Git, which is also launched from an interactive shell most of the time.
fn inherit_interactive_login_shell_environment_if_not_launched_from_terminal() {
    if std::env::var_os("TERM").is_some() {
        tracing::info!(
            "TERM is set - assuming the app is run from a terminal with suitable environment variables"
        );
        return;
    }

    fn doit() {
        if let Some(terminal_vars) = but_core::cmd::extract_interactive_login_shell_environment() {
            tracing::info!(
                "Inheriting static interactive shell environment, valid for the entire runtime of the application"
            );
            for (key, value) in terminal_vars {
                unsafe {
                    std::env::set_var(key, value);
                }
            }
        } else {
            tracing::info!(
                "SHELL variable isn't set - launching with default GUI application environment "
            );
        }
    }
    if cfg!(windows) {
        // This can be slow on Windows IF it runs, so background it.
        // This could also trigger a race, so let's only do it when we must, and hope that this works
        // in the few occasions where it may run.
        std::thread::spawn(doit);
    } else {
        doit();
    }
}

/// Whether the desktop app of any channel, as they share their settings, has run on this machine.
///
/// It goes by files that the CLI never writes: the log folder both clients make when they start,
/// and the web app's saved window, in case the logs were cleaned up. Linux has only the first.
#[cfg(feature = "builtin-gpui")]
fn desktop_app_has_run() -> bool {
    but_path::AppChannel::ALL.into_iter().any(|channel| {
        but_path::app_log_dir_for_channel(channel).is_ok_and(|dir| dir.exists())
            || but_path::app_data_dir_for_channel(channel)
                .is_ok_and(|dir| dir.join(".window-state.json").exists())
    })
}

/// Install the update the feed offers, with the updater the web app uses, for the native
/// client, which started this run to do it and stays open meanwhile. No window opens; stdout
/// gets how much has downloaded, in percent, a line each time it changes, and a failure ends
/// the run with its message on stderr. When the feed has nothing newer and this binary isn't
/// the client's version, the update was installed under the client, and the run ends with
/// [`but_gpui::UPDATE_INSTALLED_BEFORE`].
#[cfg(feature = "builtin-gpui")]
fn install_update_for_gpui(
    context: tauri::Context<tauri::Wry>,
    client_version: std::ffi::OsString,
) -> anyhow::Result<()> {
    use std::io::Write as _;
    use tauri_plugin_updater::UpdaterExt as _;

    /// Whether it found an update to install.
    async fn install(app: &tauri::AppHandle) -> anyhow::Result<bool> {
        let Some(update) = app.updater()?.check().await? else {
            return Ok(false);
        };
        let (mut downloaded, mut shown) = (0, None);
        let bytes = update
            .download(
                |chunk, total| {
                    downloaded += chunk as u64;
                    let percent = total.map(|total| downloaded * 100 / total.max(1));
                    if percent != shown {
                        shown = percent;
                        if let Some(percent) = percent {
                            // The client may have quit, which doesn't stop the install.
                            writeln!(std::io::stdout(), "{percent}").ok();
                        }
                    }
                },
                || {},
            )
            .await?;
        update.install(bytes)?;
        Ok(true)
    }

    let version = context.package_info().version.to_string();
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // No Dock icon beside the client's.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let code = match install(&app).await {
                    Ok(true) => 0,
                    // Older clients pass `1`, not their version, and show this message for
                    // any code but 0.
                    Ok(false) => {
                        eprintln!("there's no newer version");
                        if client_version == version.as_str() {
                            1
                        } else {
                            but_gpui::UPDATE_INSTALLED_BEFORE
                        }
                    }
                    Err(err) => {
                        eprintln!("{err:#}");
                        1
                    }
                };
                // Not `app.exit`, which ends the run with 0 whatever the code.
                std::process::exit(code);
            });
            Ok(())
        })
        .run(context)?;
    Ok(())
}

/// The update feed the web app asks for this build: its updater's first endpoint, filled in
/// as the updater fills it for this machine and version.
#[cfg(feature = "builtin-gpui")]
fn update_feed(context: &tauri::Context<tauri::Wry>) -> Option<String> {
    let updater = context.config().plugins.0.get("updater")?;
    let endpoint = updater.get("endpoints")?.get(0)?.as_str()?;
    let version = context.package_info().version.to_string();
    Some(
        endpoint
            // Tauri's name for the OS.
            .replace(
                "{{target}}",
                match std::env::consts::OS {
                    "macos" => "darwin",
                    os => os,
                },
            )
            .replace("{{arch}}", std::env::consts::ARCH)
            .replace("{{current_version}}", &version),
    )
}
