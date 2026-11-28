# xdg-desktop-portal-gtk4

A GTK4-based backend for [xdg-desktop-portal](https://github.com/flatpak/xdg-desktop-portal).

Enables sandboxed applications (like Flatpaks and Snaps) to securely interact with the host system, providing native GTK4 dialogs for file picking, app choosing, and more. Use this as your primary portal backend on Wayland compositors (like Sway, Hyprland) or X11 to benefit from modern GTK4 features like updated UI elements and native file picker thumbnails.

![Native GTK4 file chooser with thumbnails](./static/screenshots/file-chooser-open.png)

## Screenshots

A selection of the native GTK4 dialogs provided by the backend:

| Save File | App Chooser |
| :-------: | :---------: |
| <img src="./static/screenshots/file-chooser-save.png" width="400" alt="GTK4 Save File dialog"> | <img src="./static/screenshots/app-chooser.png" width="400" alt="GTK4 App Chooser dialog"> |

| Device Access | USB Device Access |
| :-----------: | :---------------: |
| <img src="./static/screenshots/access.png" width="400" alt="GTK4 device access dialog"> | <img src="./static/screenshots/usb.png" width="400" alt="GTK4 USB device access dialog"> |

| Print | Dynamic Launcher |
| :---: | :--------------: |
| <img src="./static/screenshots/print.png" width="400" alt="GTK4 Print dialog"> | <img src="./static/screenshots/dynamic-launcher.png" width="400" alt="GTK4 Dynamic Launcher dialog"> |

_More screenshots are available in [`static/screenshots/`](./static/screenshots/)._

## Supported Portals

| Portal Interface  | Description                                                   |
| ----------------- | ------------------------------------------------------------- |
| `Access`          | Prompting for device/resource access                          |
| `Account`         | Providing user account information                            |
| `AppChooser`      | Selecting an application to open a file or URI                |
| `Clipboard`       | Bridging clipboard access between sandboxes and host          |
| `DynamicLauncher` | Managing dynamic desktop launchers                            |
| `Email`           | Composing emails                                              |
| `FileChooser`     | Opening and saving files (with native GTK4 UI)                |
| `Inhibit`         | Inhibiting session state (like sleep or logout)               |
| `Lockdown`        | Querying locked-down features                                 |
| `Notification`    | Displaying desktop notifications                              |
| `Print`           | Printing documents (Linux only)                               |
| `Settings`        | Reading desktop settings (such as color-scheme for dark mode) |
| `USB`             | Managing USB device access                                    |

## Dependencies

**Build:** Rust >= 1.92, `pkg-config`, `make`, GTK 4, GLib 2.0  
**Runtime:** `xdg-desktop-portal`

## Installation

### Standard Build (Quick Start)

Build the binary with Cargo, then install it together with the integration files using `make`:

```bash
cargo build --release

# Install the binary, DBus services, systemd units, and portal configurations
sudo make install PREFIX=/usr
```

> [!NOTE]
> For build dependencies and installation details, please see **[BUILD.md](./BUILD.md)**.

### Nix / NixOS

A Flake is provided for Nix users:

```bash
nix build .#xdg-desktop-portal-gtk4
nix develop # For a configured development shell
```

**NixOS Configuration:**

```nix
{ inputs, pkgs, ... }: {
  xdg.portal = {
    enable = true;
    extraPortals = [
      inputs.xdg-desktop-portal-gtk4.packages.${pkgs.stdenv.hostPlatform.system}.xdg-desktop-portal-gtk4
    ];
    config.common.default = [ "gtk4" ];
  };
}
```

## Configuration

To make your compositor use this backend, configure `xdg-desktop-portal`. Create or edit `~/.config/xdg-desktop-portal/portals.conf`:

```ini
[preferred]
default=gtk4
```

To only use it for specific portals (like the FileChooser), while keeping another backend as default:

```ini
[preferred]
default=hyprland
org.freedesktop.impl.portal.FileChooser=gtk4
```

Apply the changes:

```bash
systemctl --user restart xdg-desktop-portal
```

## Logging & Debugging

On Linux, when built with the `systemd` feature and started with stderr connected to the journal, the daemon logs directly to the systemd journal via `tracing-journald`. Otherwise it logs to stderr. The `systemd` feature has no effect on non-Linux targets (journald is Linux-only).

Enable debug logging via environment variables:

```bash
# Start manually for debugging
RUST_LOG=debug xdg-desktop-portal-gtk4
```

View background service logs:

```bash
journalctl --user -u xdg-desktop-portal-gtk4 -f
```

## Compilation Features

Portals can be selectively disabled at compile-time to reduce binary size. By default, **all portals available on the target** are enabled: the `Print` portal (GTK's Unix print API) and journald logging require Linux and are compiled out elsewhere.

Disable default features in Cargo to build only what you need:

```bash
cargo build --release --no-default-features --features "file_chooser,settings"
```

_(See [`Cargo.toml`](./Cargo.toml) for the full list of portal features)._

## Development & Architecture

`xdg-desktop-portal-gtk4` bridges the asynchronous, multi-threaded world of D-Bus with the single-threaded, thread-affine world of GTK 4. 

### High-Level Overview

The system strictly separates D-Bus communication from UI rendering to prevent blocking either subsystem. It achieves this by utilizing two primary threads:

1. **GTK Main Thread**: The main process thread. It initializes GTK, runs the GLib `MainLoop`, and handles all widget creation, rendering, and window events.
2. **Tokio Background Thread**: A dedicated OS thread running a single-threaded (`current_thread`) Tokio async runtime. It owns the `zbus` connection, the object server, and handles all incoming D-Bus requests and background async tasks. CPU-heavy or blocking tasks are offloaded to dedicated background threads via `tokio::task::spawn_blocking`.

### Mermaid Diagram

```mermaid
sequenceDiagram
    participant DBus as D-Bus Session Bus
    participant Tokio as Tokio Thread (zbus)
    participant GTK as GTK Main Thread (GLib)

    DBus->>Tokio: Method Call (e.g., OpenFile)
    activate Tokio
    Tokio->>Tokio: Wrap in `run_request` (SessionManager)
    Tokio->>GTK: `run_ui_task` sends closure via mpsc
    activate GTK
    GTK->>GTK: glib::spawn_local executes UI logic
    GTK->>GTK: Create & Show Dialog
    GTK-->>Tokio: (Tokio task awaits oneshot::Receiver)
    deactivate GTK
    
    Note over GTK: User interacts with dialog
    
    GTK->>GTK: User makes a choice
    activate GTK
    GTK->>Tokio: Send result via oneshot::Sender
    deactivate GTK
    Tokio->>Tokio: Task resumes
    Tokio->>DBus: Method Return (Response)
    deactivate Tokio
```

### Component Responsibilities and Integration

- **GTK & GLib**: At startup, `Ui::new()` establishes a `MainContext` and creates an `unbounded_channel` (`UiProxy`). The receiving end is attached to the GLib main loop via `spawn_local`, which continually executes received closures on the main thread.
- **Tokio & zbus**: The background Tokio thread accepts D-Bus requests. Because GTK 4 objects are `!Send` and `!Sync`, Tokio tasks *never* touch UI elements directly.
- **The Bridge (`run_ui_task`)**: When a D-Bus handler needs UI interaction, it calls `run_ui_task`. This sends a closure over the `UiProxy` channel to the GTK thread. The closure receives a `oneshot::Sender` to transmit the user's decision back to the suspended Tokio task.

### Concurrency Model

- **`std::sync::mpsc`**: Used during startup to block the main thread until the Tokio thread successfully acquires the D-Bus name.
- **`tokio::sync::oneshot`**: Used for transferring results from the GTK thread back to Tokio, and for passing shutdown/cancellation signals.
- **`tokio::sync::mpsc::unbounded_channel`**: Used by `UiProxy` to queue closures for the GTK main loop.
- **`std::sync::Mutex`/`RwLock`**: Used for shared synchronous state (like session tracking). Locks are acquired via the helpers in `src/locking.rs`, which recover from poisoning; on Linux the futex-based std mutex also keeps the release binary smaller than parking_lot.

### Design Rationale

This architecture isolates I/O-bound D-Bus operations from the UI thread. Using closures dispatched over a channel keeps GTK thread-affinity guarantees intact while avoiding complex `Mutex` sharing of UI widgets. It is highly resilient: if the D-Bus name is lost (e.g., replaced by another portal instance), the Tokio thread receives the signal and gracefully initiates a shutdown of the GTK main loop.

### Additional Subsystems

- **Internationalization (i18n):** Uses `rust-i18n`. Locales are stored in [`locales/`](./locales/).

## Acknowledgements & License

Originally created by [mahkoh](https://github.com/mahkoh). Inspired by the KDE and GNOME portal implementations.

For a comprehensive list of other available backend implementations (such as `xdg-desktop-portal-kde`, `xdg-desktop-portal-gnome`, `xdg-desktop-portal-wlr`, `xdg-desktop-portal-hyprland`, `xdg-desktop-portal-cosmic`, etc.), please see the [Arch Linux Wiki](https://wiki.archlinux.org/title/XDG_Desktop_Portal#List_of_backends_and_interfaces) or the official [Flatpak Portal Documentation](https://flatpak.github.io/xdg-desktop-portal/docs/).

Licensed under the **GNU Lesser General Public License v2.1**.
