# Mouse Reconnect

Mouse Reconnect is a Windows tray utility for handing off a paired Bluetooth mouse. Press **Ctrl+Alt+M** to release the selected mouse from this PC or try to reconnect it.

## Install

Run the x64 setup program on Windows 10 (version 2004 or later) or Windows 11. Pick a paired mouse and decide whether to launch at sign-in. Setup asks for administrator approval once to install the application and authorize the selected mouse. You can choose another mouse or change **Launch at sign-in** from the tray menu. A different mouse may need one approval when you first select it.

The app finds Bluetooth endpoints with a Windows mouse device attached. A device that was just paired may take a few seconds to appear while Windows installs its input driver. If you install before pairing, use **Refresh paired mice** after pairing it in Windows.

The app stays idle in the tray until you use the hotkey or the menu. The Windows tasks used by the hotkey run the system's PnP utility against the selected mouse's fixed device ID. They only run on demand. The sign-in option starts the tray app.

Releasing a mouse preserves the Windows pairing. A single-pairing mouse such as the Logitech M240 may require its physical pairing button after you pair it with a different PC. The app can guide you through re-pairing a Bluetooth Low Energy mouse if reconnect fails. Classic Bluetooth mouse reconnects rely on Windows and the mouse initiating the link.

Use **Installed apps** to uninstall. If the app is open, exit from the tray first.

## Build

Use the Windows MSVC Rust toolchain, the Windows SDK resource compiler, and Inno Setup 6. Run `.\Build-Installer.ps1`. The installer is written to `dist`.
