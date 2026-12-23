# Monitor Switch

Monitor Switch is a small Windows tray app for monitors that are connected to two computers. When a monitor shows the other computer, the app turns it off in Windows, so no windows open where you can't see them. When you switch back, the monitor returns with its old position, resolution and refresh rate.

## What it does

- Follows the input: works when you switch in the app. If you switch on the monitor itself, the app notices it at once only on the MSI MPG271QX OLED with its USB cable connected to this PC. For other monitors, it notices the switch when you open its window.
- Input, brightness, contrast and volume of each monitor
- Turns monitors off and on in Windows by hand
- One hotkey of your choice that switches a monitor between both computers
- Local HTTP API for scripts and Stream Deck, see [docs/api.md](docs/api.md) (in German)
- Tray menu to activate all monitors or pause the automation
- Starts with Windows (on after installation, can be turned off in the settings)
- Automatic updates
- English and German interface, light and dark

The last active monitor is never turned off. When you quit the app, it brings back the monitors it turned off. After a crash, it does so at the next start.

## Requirements

- Windows 11
- An NVIDIA graphics card, because the app talks to the monitors through the NVIDIA driver
- Monitors with DDC/CI turned on

## Set up

Open the settings from the tray menu. For each monitor, choose the input of this PC and the input of the other computer, and turn on the rule that turns the monitor off in Windows while it does not show this PC. The rule is off for every monitor except the MSI MPG271QX OLED, which the app was made for.

The names of the inputs come from a list of common codes. If a name is wrong for your monitor, you can enter your own.

## Download and install

Download the latest version from the [Releases page](https://github.com/Diddlik/monitor-switch/releases/latest).

| File | Use |
|---|---|
| `Monitor.Switch_<version>_x64-setup.exe` | Installer. It updates itself when a new version comes out. |
| `Monitor-Switch_<version>_x64-portable.exe` | Single program file. It tells you about a new version, but you download it yourself. |

The app checks GitHub for a new version when it starts and every 6 hours after that. It only installs updates with a valid signature.

## Build from source

You need [Rust](https://www.rust-lang.org/tools/install) and [Node.js](https://nodejs.org/).

```
npm install
npm run tauri dev
```

## Release

1. Once, add the repository secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. The build fails without them.
2. Push a version tag, e.g. `git tag v0.2.0 && git push origin v0.2.0`.
3. GitHub Actions runs the tests and publishes the installer, the portable exe and the update files.

The version comes from the tag, so `v0.2.0` becomes `0.2.0`.

## License

[MIT](LICENSE)
