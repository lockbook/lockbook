mod ci;
mod local;
mod places;
mod releaser;
mod utils;

use cli_rs::arg::Arg;
use cli_rs::cli_error::Exit;
use cli_rs::command::Command;
use cli_rs::flag::Flag;
use cli_rs::parser::Cmd;
use releaser::version::BumpType;

use crate::releaser::android::AndroidTrack;
pub use releaser::version::set_android_version_code;

fn main() {
    Command::name("lbdev")
        .description("Tool for maintainers to dev, check and release Lockbook.")
        .with_completions()
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand(
            Command::name("apple")
                .description("utilties for building for apple development or launching lockbook on apple devices.")
                .subcommand(
                    Command::name("ws")
                        .description("build workspace for a given apple platform")
                        .subcommand(Command::name("all").handler(local::apple_ws_all))
                        .subcommand(Command::name("macos").handler(local::apple_ws_macos))
                        .subcommand(Command::name("ios").handler(local::apple_ws_ios))
                )
                .subcommand(
                    Command::name("run")
                        .description("build workspace and run on a given macOS or iOS device")
                        .subcommand(Command::name("macos").description("runs lockbook macOS on this device").handler(local::apple_run_macos))
                        .subcommand(Command::name("ios").description("deploys lockbook to a connected iOS device").input(Arg::str("device-name").description("looks up a device udid by the given friendly name, builds lb and deploys it on that device.").completor(local::apple_device_name_completor)).handler(|device| local::apple_run_ios(device.get())))
                        .subcommand(Command::name("sim").description("builds lockbook for the iOS simulator and launches it on the given simulator").input(Arg::str("simulator").description("a simulator name or udid from `xcrun simctl list devices available`").completor(local::simulator_name_completor)).handler(|sim| local::apple_run_sim(sim.get())))
                )
        )
        .subcommand(
            Command::name("android")
                .description("utilties for building for android development or launching lockbook on android devices.")
                .subcommand(
                    Command::name("ws")
                        .description("build workspace for android").handler(local::android_ws)
                )
                .subcommand(
                    Command::name("run")
                        .description("builds the debug app, installs it over the existing one keeping its data, and launches it")
                        .input(Arg::str("device").description("an adb serial or model name from `adb devices -l`").completor(local::android_device_completor))
                        .handler(|device| local::android_run(device.get()))
                )
        )
        .subcommand(Command::name("server").handler(local::server))
        .subcommand(
             Command::name("releaser")
                .description("Lockbook's release automation")
                .subcommand(
                    Command::name("bump-versions")
                        .input(Arg::name("bump-type").default(BumpType::Today))
                        .handler(|bump| releaser::version::bump(bump.get())),
                    )
                .subcommand(Command::name("github-release").description("Create or resume a draft release").handler(releaser::github::create_release))
                .subcommand(Command::name("publish-release").description("Verify and publish the staged GitHub draft").handler(releaser::github::publish))
                .subcommand(Command::name("apple")
                    .subcommand(Command::name("all").handler(releaser::apple::release))
                    .subcommand(Command::name("cli").handler(releaser::apple::cli::release))
                    .subcommand(Command::name("cli-build").handler(releaser::apple::cli::build))
                    .subcommand(Command::name("update-brew").handler(releaser::apple::cli::update_brew))
                    .subcommand(Command::name("ios").handler(|| releaser::apple::ios::release(true)))
                    .subcommand(Command::name("mac-app-store").handler(|| releaser::apple::mac::app_store(true)))
                    .subcommand(Command::name("mac-gh").description("Stage the standalone DMG and Sparkle archive for GitHub Releases").handler(|| releaser::apple::mac::standalone(true)))
                    .subcommand(Command::name("prepare-sparkle").description("Install Sparkle tools and configure the app if SPARKLE_PUBLIC_KEY is set").handler(|| releaser::apple::sparkle::prepare(false)))
                    .subcommand(Command::name("sign-updates")
                        .description("Sign the staged Sparkle appcast and updates")
                        .input(Flag::bool("local").description("Use a local appcast and previous-<build>.zip for offline testing"))
                        .handler(|local| releaser::apple::sparkle::sign_updates(local.get())))
                    .subcommand(Command::name("app-store-submit").description("submits the archived iOS and macOS builds for app store review").handler(releaser::apple::app_store::submit_for_review))
                )
                .subcommand(Command::name("android")
                    .subcommand(Command::name("all").handler(|| releaser::android::release(true, true, AndroidTrack::Production)))
                    .subcommand(Command::name("prod-play-store").handler(|| releaser::android::release(true, false, AndroidTrack::Production)))
                    .subcommand(Command::name("internal-play-store").handler(|| releaser::android::release(true, false, AndroidTrack::Internal)))
                )
                .subcommand(
                    Command::name("windows")
                        .subcommand(Command::name("all").handler(releaser::windows::release))
                        .subcommand(Command::name("all-arm").handler(releaser::windows::release_arm))
                        .subcommand(Command::name("cli").handler(releaser::windows::cli::release))
                        .subcommand(Command::name("cli-arm").handler(releaser::windows::cli::release_arm))
                        .subcommand(Command::name("desktop").handler(releaser::windows::desktop::release))
                        .subcommand(Command::name("desktop-arm").handler(releaser::windows::desktop::release_arm))
                        .subcommand(Command::name("desktop-build").handler(releaser::windows::desktop::build))
                        .subcommand(Command::name("desktop-build-arm").handler(releaser::windows::desktop::build_arm))
                        .subcommand(Command::name("store-pack").handler(releaser::windows::store::pack))
                        .subcommand(Command::name("store-pack-arm").handler(releaser::windows::store::pack_arm))
                        .subcommand(Command::name("store-bundle").handler(releaser::windows::store::bundle)),
                )
                .subcommand(
                    Command::name("linux")
                        .subcommand(Command::name("all").handler(releaser::linux::release))
                        .subcommand(
                            Command::name("cli")
                                .subcommand(Command::name("all").handler(releaser::linux::cli::release))
                                .subcommand(Command::name("gh").handler(releaser::linux::cli::bin_gh))
                                .subcommand(Command::name("deb").handler(releaser::linux::cli::upload_deb))
                                .subcommand(Command::name("snap").handler(releaser::linux::cli::update_snap))
                                .subcommand(Command::name("aur").handler(releaser::linux::cli::update_aur)),
                        )
                        .subcommand(
                            Command::name("desktop")
                                .subcommand(Command::name("all").handler(releaser::linux::desktop::release))
                                .subcommand(Command::name("gh").handler(releaser::linux::desktop::upload_gh))
                                .subcommand(Command::name("appimage").handler(releaser::linux::desktop::upload_appimage_gh))
                                .subcommand(Command::name("appimage-build").handler(releaser::linux::desktop::build_appimage))
                                .subcommand(Command::name("deb").handler(releaser::linux::desktop::upload_deb_gh))
                                .subcommand(Command::name("snap").handler(releaser::linux::desktop::update_snap))
                                .subcommand(Command::name("aur").handler(releaser::linux::desktop::update_aur))
                                .subcommand(Command::name("flatpak").handler(releaser::linux::desktop::update_flatpak)),
                        )
                )
                .subcommand(
                    Command::name("publish-crate")
                        .input(Arg::name("package"))
                        .handler(|package| releaser::crates_io::release_crate(package.get())),
                )
        )
        .subcommand(
            Command::name("update")
                .description("update the lbdev binary to the latest from your current source tree.")
                .handler(utils::update_self)
        )
        .subcommand(
            Command::name("fish-completions")
                .description("install completions for the fish shell")
                .handler(utils::fish_completions)

        )
        .subcommand(
            Command::name("ci")
                .description("The commands run by CI. Sourcing dependencies is out of scope for this program")
                .subcommand(Command::name("fmt").handler(ci::fmt))
                .subcommand(Command::name("clippy").handler(ci::clippy))
                .subcommand(Command::name("start-server").handler(ci::run_server_detached))
                .subcommand(Command::name("rust-tests").handler(ci::run_rust_tests))
                .subcommand(Command::name("kill-server").handler(ci::kill_server))
                .subcommand(Command::name("server-logs").handler(ci::print_server_logs))
                .subcommand(Command::name("android-lint").handler(ci::lint_android))
                .subcommand(Command::name("android-format").handler(ci::format_android))
                .subcommand(Command::name("assert-git-clean").handler(ci::assert_git_clean))
                .subcommand(Command::name("assert-no-udeps").handler(ci::assert_no_udeps))
                .subcommand(
                    Command::name("assert-clients-without-server")
                        .handler(ci::assert_clients_without_server),
                )
        )
        .parse()
        .exit();
}
