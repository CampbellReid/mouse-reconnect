# Mouse Pair Watch

Move a Bluetooth Low Energy mouse between Windows PCs by putting it into pairing mode and pressing **Ctrl+Alt+M** on the receiving PC. Mouse Pair Watch is the current app in the Mouse Reconnect project.

## Set up each PC

1. Install Mouse Pair Watch and launch it. Exit the older Mouse Reconnect app if it still owns Ctrl+Alt+M.
2. Pair your mouse once in Windows Bluetooth settings so it appears in the tray's **Choose mouse** menu. If you just paired it, use **Refresh paired mice**.
3. Choose the mouse. The app saves its display name locally and continues matching it after its Bluetooth address changes. Repeat on the second PC. You can choose another mouse at any time from the tray.

Only paired Bluetooth LE mice with a Windows mouse driver appear in the chooser. Choose a unique display name if several nearby devices have the same name. The app avoids pairing when more than one matching device is available.

## Switch PCs

Hold the mouse's pairing button until its light blinks, then press **Ctrl+Alt+M** on the receiving PC. The tray light is **amber** while searching or pairing, **green** once Bluetooth connects, and **red** while disconnected and idle. Follow Windows' pairing confirmation if it appears. If pairing stops with an error, use the Windows **Connect** notification or press **Ctrl+Alt+Shift+M** to open Bluetooth settings.

After a sustained disconnect, the source PC removes its saved Windows pairing and stays idle. The selected name remains saved. Powering the mouse off can also trigger removal. To relinquish the mouse immediately, press the hotkey while connected or use **Release saved pairing** in the tray.

Search starts off at launch or sign-in. Windows can still reconnect to a saved pairing. Launch at sign-in is optional. The app runs as your normal user.

If you use Remote Desktop, pair the mouse to the PC running the Remote Desktop client so its input is forwarded into the session.

## Diagnose a slow connection

Choose **Open diagnostic log** in the tray. The log records UTC timestamps for the hotkey, discovery, Windows pairing results, and Bluetooth connection changes. The `elapsed_ms` values show how long individual steps took. Use Windows device setup events to check when the mouse driver started.

The app keeps the current log and one previous log in `%LOCALAPPDATA%\Mouse Pair Watch`, up to 256 KiB each.

## Build

Use the Windows MSVC Rust toolchain, Windows SDK, and Inno Setup 6. Run **Build-Installer.ps1** to write the x64 installer to **dist**.
