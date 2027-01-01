# RustGate

A remote connection manager for Windows and Linux, written in Rust. One program for RDP, SSH, VNC, MikroTik RouterOS, SFTP, FTP, Telnet and websites, with an encrypted vault for your connections.

**[Download the newest version](https://github.com/procden/rustgate/releases/latest)** for Windows (setup) or Linux (AppImage). It is free and open source.

![An SSH terminal with the AI agents of that server beside it. The tab of another server is green, because an agent there has finished](docs/agents.png)

- [AI agents on your servers](#ai-agents-on-your-servers), and [letting one work on your own computer](#let-an-agent-on-a-server-work-on-your-computer)
- [Terminals](#terminals) · [Files](#files) · [From server to server](#from-server-to-server) · [Remote desktops](#remote-desktops) · [MikroTik](#mikrotik-routers)
- [Finding and ordering connections](#finding-and-ordering-connections) · [Moving in from another program](#moving-in-from-another-program) · [Safe by design](#safe-by-design)
- [Everything it does, and what is missing](#everything-it-does) · [Status](#status) · [Installing](#installing-and-updating)

*The pictures show RustGate 0.8 on Linux with made-up servers, names and agents. The remote desktop is a Windows Server 2025 recorded by the tests of RustGate.*

## AI agents on your servers

If Claude Code, Codex, Gemini CLI or another agent runs on a server, **Agents** above the terminal shows it, in a normal terminal as well as in tmux or screen:

- **What each one is doing:** those that need you first, then those that work and those that are ready, with the model, the length of the conversation and the cost.
- **How much of your plan is used,** for Claude Code and Codex, and when it starts again.
- **Tabs that call you:** the tab of a connection turns amber when an agent there needs you, and green when one has finished. Notifications of Windows or Linux can be turned on as well.

| Start an agent that goes on without you | See what an agent has changed |
|---|---|
| ![Starting an agent in a folder, in tmux](docs/agent-start.png) | ![The changed files of a project, line by line](docs/agent-diff.png) |
| Choose a folder on the server. With tmux or screen there, the agent goes on when you disconnect, and you open it again from the list. | Every line that differs from the last commit, without leaving RustGate. A screenshot can be pasted into the terminal for the agent, too. |

### Let an agent on a server work on your computer

An agent on a server normally sees only that server. With RustGate you can lend it your own computer: the agent stays where it is, with its conversation and its tools, and can also read your local project, change files in it, and run commands here. For example, it can take a design from the folder on your laptop, fix the style sheet there, and build the page to see whether it works.

Nothing but RustGate is needed on your computer, and no port is opened. The requests come through the SSH connection that is open anyway, and RustGate decides about each of them. It is off until you turn it on.

**1. Let one session in.** Press the screen button on an agent, or tick **It may use this computer** when you start one. Only that session gets access. Others on the same server are not told about it.

![Choosing how far an agent is trusted: Read only, Ask, Auto or Full access](docs/agent-access.png)

| | Reads | Changes files | Runs commands |
|---|---|---|---|
| **Read only** | In your folders | No | No |
| **Ask** | In your folders | After your yes | After your yes |
| **Auto** | In your folders | By itself, in your folders | By itself, but asks if a command looks risky |
| **Full access** | Everywhere | By itself, everywhere | By itself |

It lasts until you disconnect, for 30 minutes, 1 hour or 8 hours, or always, on every connection to that server.

**2. Say yes or no.** You see every changed line, and the exact command with the agent's reason and what is risky about it. **Allow and ask less…** changes the level on the spot.

| It wants to change a file | It wants to run a command |
|---|---|
| ![The change with its lines, and the buttons Refuse, Allow and ask less, and Allow once](docs/agent-change.png) | ![The command, the folder, the reason of the agent, and a warning](docs/agent-command.png) |

**3. Look back, or stop.** **History** keeps what agents did here and what you refused. **Stop** ends all access at once.

![The history with a change that was allowed and one that was refused](docs/agent-history.png)

It works with Claude Code and Codex on Linux servers over SSH. What an agent reads goes to the server and to the company behind the AI. With **Full access** it can do everything you can, so choose that only if you could live with the worst. [SECURITY.md](SECURITY.md) says what this protects and what not.

## Terminals

![Two servers side by side: a command being edited before it is sent, and the files of the other server](docs/side-by-side.png)

- **Side by side, full screen or windows of their own,** and the same server as often as you like.
- **Edit before you send:** Ctrl+Shift+E opens what you have typed in a text field, where you can click, select and undo.
- **Persian, Arabic and Hebrew** in the right order and joined, also mixed with English, with a font of their own.
- **Passwords, keys, one-time codes, tunnels and jump hosts,** and snippets for commands you use often.

| Find, with marks on the scroll bar | Edit files on the server |
|---|---|
| ![Every place where 500 was found is marked, also on the scroll bar](docs/terminal-search.png) | ![The text editor with a configuration file](docs/editor.png) |

## Files

![Files of this computer on the left and of the server on the right](docs/files.png)

SFTP and FTP in two panes, or beside an SSH terminal. Folders, several copies at once, large files over several connections, and pausing and going on where a copy stopped. Type a path and press Tab to complete it, as in a shell.

### From server to server

![Choosing whether files go straight from server to server or through this computer](docs/send-to.png)

**Send to…** copies between any two open connections: SSH, SFTP and remote desktops, in every direction. The files go straight from one server to the other, so your own line does not slow them down, and the copy goes on when RustGate is closed. If the servers do not reach each other, or for FTP, the files go through your computer.

## Remote desktops

![A Windows desktop with a download that can be paused](docs/remote-desktop.jpg)

- **Downloads like in a download manager:** copy files on the server, and RustGate fetches many parts at once, can pause, and goes on after a broken connection.
- **Resolution, scaling and quality** for each connection, local drives and folders on the server, sound, clipboard, RD Gateway and screenshots.
- **VNC** too, also through an SSH server.

## MikroTik routers

![The firewall rules of a router in a table](docs/mikrotik.png)

Enter the same address, user name and password as in WinBox, such as `192.0.2.1:8291`. No other port and nothing in the router has to be opened. 26 sections with live tables, where you can add, edit, enable, disable and remove entries, and a terminal. The real WinBox opens with one click.

## Finding and ordering connections

![The start page with recent connections and favorites](docs/home.png)

| Press `/` to find everything | Eight kinds of connections |
|---|---|
| ![Searching connections, open tabs and settings at once](docs/search.png) | ![A new connection: RDP, SSH, VNC, MikroTik, SFTP, FTP, Telnet or a website](docs/new-connection.png) |

Folders you arrange by dragging, tags, colours and favorites, logins shared by many connections, templates, editing many at once, a recycle bin and undo. **Tools** has ping, trace route, open ports, name lookup, Wake on LAN and a password generator.

## Moving in from another program

| Import | Export |
|---|---|
| ![Import from Remote Desktop Manager, mRemoteNG, WinBox, PuTTY and more](docs/import.png) | ![Export with a choice of format, connections and protection](docs/export.png) |

You see every entry before anything is saved, and can undo an import. [Which formats carry passwords](#import-and-export)

## Safe by design

![Asking whether this is the right server, with its fingerprint, before a password is sent](docs/server-identity.png)

- **An encrypted vault** for connections and passwords, which locks itself when you are away.
- **No password before the server is known:** a new server is shown to you first, and a changed one gives a warning.
- **No account, and no usage data is sent.** RustGate asks GitHub once a day for a new version, which can be turned off.

More under [Security](#security).

## Everything it does

| | Built | Not yet |
|---|---|---|
| **Sessions** | Tabs, side by side, own windows, full screen, moving between them without reconnecting, the same server several times, reconnecting on its own, reopening after a restart | |
| **RDP** | NLA, RD Gateway, H.264, resolution, scaling and quality, clipboard, local drives and folders on the server, downloads that resume, sound, admin session, view only, screenshots | Printers, several monitors, RemoteApp |
| **SSH** | Passwords, keys (OpenSSH and PuTTY), one-time codes, SSH agent, tunnels, SOCKS proxy, jump hosts, files beside the terminal, editing a command before it is sent, find with marks on the scroll bar, recording, fonts, colours, snippets, the AI agents on the server with their usage, and notifications if you want them | X11 |
| **Terminal text** | UTF-8 and older encodings such as Windows-1256; Persian, Arabic and Hebrew in reading order, joined, with a font of their own; mixed paragraphs, paths and tables | |
| **SFTP and FTP** | Two panes, folders, several copies at once, large files over several connections, pausing and resuming, conflicts, a text editor with colours and find and replace, renaming, permissions, search, Tab completion of paths; FTP with TLS or without | Keeping two folders in step |
| **Between servers** | Copies straight from one server to the other for SSH, SFTP and remote desktops, or through your computer; continuing after a break; comparing every file | FTP goes through your computer only |
| **VNC** | ZRLE, TRLE, CopyRect, scaling, view only, through an SSH server | Encryption of its own, Tight |
| **MikroTik** | Connects through the WinBox port alone; 26 sections with live tables, add, edit, enable, disable and remove; terminal; opens the real WinBox | Safe Mode, graphs, file transfer. MAC addresses open in WinBox only |
| **Organising** | Search over everything, folders, saved logins, logins for folders, templates, tags, colours, favorites, editing many at once, recycle bin, history, undo | Sharing between users, several vaults |
| **Updates** | A setup for Windows, and updates from inside the program on Windows and Linux | Code signing |
| **Tools** | Ping, trace route, open ports, name lookup, Wake on LAN, password generator | |

## Status

Version 0.8, an early build. The automatic tests pass on Windows and Linux, and the program is started on both before every release. **It has been tested little against real Windows servers:** the automatic tests sign in to two desktops of one Windows Server 2025 and copy files between them. So try it on machines that do not matter first.

Tested on Linux: SSH, SFTP, tunnels and jump hosts against a real OpenSSH server; FTP against Pure-FTPd, ProFTPD and vsftpd; MikroTik against real RouterOS 7.25.3 and 6.49.17 in virtual machines; RDP with downloads, shared folders and changes of resolution, VNC, Telnet and the MikroTik API against small test servers. The interface was tested under Linux too. Straight copies from server to server were tested between SSH servers and between those two Windows desktops, but not yet between SSH and a remote desktop, nor between Windows servers in different networks. No RD Gateway, VNC product or physical MikroTik device has been tried by the developers. H.264, sound, copying files with Ctrl+V, the RD Gateway, the SSH agent and Wake on LAN are built in but untested. Imports were tested with passwords written by the real mRemoteNG; the RDM and WinBox formats are not documented by their makers and were tested only with files made for the tests.

The list of AI agents and their access to your computer were tested mostly with stand-ins for the agents. Letting a Codex session in has not been tried with the real program.

## Installing and updating

Get the newest version from the [releases](https://github.com/procden/rustgate/releases/latest).

- **Windows:** start `RustGate-Setup.exe`. It installs RustGate for you alone, in `%LOCALAPPDATA%\Programs\RustGate`, and needs no administrator. It is not code-signed, so SmartScreen may warn: choose **More info**, **Run anyway**. Remove it like any other program in the Windows settings; your vault stays.
- **Linux:** see [On Linux](#on-linux).

RustGate asks GitHub once a day whether there is a new version, and shows **Update** at the top if so. Nothing is downloaded or installed until you say so. **Settings**, **About and updates** has the switch for it and a button to look at once.

## Using it

- **Search everything:** press `/`, or Ctrl+Shift+K inside a session.
- **Your order in the list:** drag a connection or a folder up or down; a line shows where it goes. Drop it on a folder to put it inside. Hold it over a closed folder for a moment, and the folder opens. The two buttons above the list expand and collapse all folders.
- **Side by side:** drag a tab to an edge of the session, or use the split button at the top right.
- **Own window:** drag a tab to the middle, or press Ctrl+Shift+D. The same key puts it back.
- **Edit before sending:** press Ctrl+Shift+E while you type in a terminal, or choose **Edit** above it. What you have typed opens in a text field. Ctrl+Enter sends it, **Put back** leaves it in the terminal, and Esc cancels.
- **Edit files:** choose **Edit**, **A file on this server…** and type a part of the name, or right-click a selected name in the terminal. Ctrl+S saves. If somebody else changed the file meanwhile, RustGate asks first.
- **AI agents:** **Agents** above an SSH terminal lists the agents on that server, with what they are doing and how much of your plan is used. **New** starts one that goes on when the connection ends, if tmux or screen is there. The arrows on an agent show what has changed in its folder since the last commit. On a remote desktop, **Look for agents** starts a small program there that tells the same.
- **See from the tabs where you are needed:** a tab turns amber when an agent in it needs you, and green when one has finished.
- **Let an agent work on your own computer:** open **Agents** on an SSH server and press the screen button on the agent. Choose what it may do: only read, ask before everything, ask before risky commands only, or everything without asking. Only that session gets in. It goes on in a new tab as a copy of the conversation. With **Always, on every connection** it can come back whenever you connect to that server, until you press **Stop**.
- **Show a screenshot to an agent:** take it, then press Ctrl+V in the SSH terminal. RustGate asks, puts the picture on the server, and types its path.
- **Full screen:** double-click a tab, or press Ctrl+Alt+Enter. Move the pointer to the top edge to see the bar.
- **The same server again:** **Tools**, **Duplicate**, or **Open in a new tab** in the list.
- **Resolution, zoom, font, colours, encoding:** the **Display** menu above the session. It is remembered for each connection.
- **Files of an SSH server:** choose **Files** above the terminal. Type a path and press Tab to complete it.

All shortcuts are under **Settings**, **Keyboard**.

### On Linux

Download `RustGate-x86_64.AppImage`, allow it to run (`chmod +x`), and start it. It needs a 64-bit x86 system from 2022 or later, such as Ubuntu 22.04, Debian 12 or Fedora 36, with X11 or with Wayland and XWayland.

It does what the Windows version does, with these differences:

- Copied text goes both ways between your computer and a remote desktop. Files come from the server with the download of RustGate. To bring files there, drop them on the remote desktop or choose **Send**, and paste them there with Ctrl+V.
- In full screen, Alt+Tab, the Windows key and other shortcuts of the desktop go to the remote desktop (RDP). In a normal window they stay with your desktop.
- Remote desktops are drawn without H.264.
- Pictures and texts are saved to the folder for downloads without asking for a name.

### Files from one connection to another

Choose files in a file pane, or copy some on a remote desktop with Ctrl+C, and press **Send to…**. Any other open connection can take them. With two sessions side by side you can also drag them across.

Between SSH, SFTP and remote desktops the files go **straight from one server to the other**, and the copy goes on when RustGate is closed or your connection breaks:

- RustGate puts a small helper on both servers and starts it. On Linux that is `~/.cache/rustgate-copy`, on Windows `%LOCALAPPDATA%\RustGate`. The helper stays there for the next copy, and can be deleted at any time.
- If one of the servers can sign in to the other over SSH, it does, with a key made for this one copy. That key can do nothing else, ends after at most three days, and is removed when the copy ends. Your passwords and keys stay on your computer.
- Otherwise the two look for a direct way to each other through their firewalls with [iroh](https://www.iroh.computer), and use one of its public relays if there is none. The relays learn the addresses of the servers, but the files are encrypted. They can be turned off in **Settings**, **Files**.
- On a remote desktop RustGate starts the helper through the Windows **Run** window, so the desktop must be unlocked, and you should not type there for a moment. A folder called RustGate is shared with that desktop during the copy. To choose where files go, a window opens there.
- Every file is compared after the copy. After a break it goes on where it stopped.

If that is not possible, or for FTP, everything passes **through your computer**, in a private folder that is emptied afterwards. It needs room for the files on your disk, and RustGate must stay open. A remote desktop then does not tell which folder is open there, so open the folder and press Ctrl+V, or **Paste now**. **Send to…** lets you choose this way for each copy, and **Settings**, **Files** has the one it starts with.

- **Move** deletes the originals only when everything has arrived, nothing was skipped, and nothing with the same name was there before. It is not offered for files copied on a remote desktop.

### Files on a remote desktop

Copy files or folders on the server with Ctrl+C, and RustGate offers to download them. It asks for many parts of a file at once instead of one after the other, which matters most when the server is far away. A Windows server allows one connection for each session, so there is no second connection to add. If the connection breaks, reconnect and copy the same files again: the download goes on where it stopped.

Ctrl+V in Explorer works as well, in both directions. Windows does that copy itself, so it cannot be paused or resumed.

Local drives and folders can be shared under **RDP options** when editing a connection, also read-only. They appear on the server under **This PC**. Share only with servers you trust.

### Import and export

Both are in **Settings**. An import shows every entry before anything is saved, with choices for the folder, duplicates (skip, update or keep both) and passwords, and can be undone. An export can be limited by folder, protocol or single connections, and its choices can be saved under a name.

| Format | Import | Export | Passwords |
|---|---|---|---|
| RustGate `.rgx`, `.json` | Yes | Yes | Yes, `.rgx` is encrypted with its own password |
| Remote Desktop Manager `.rdm`, `.xml`, `.json`, `.csv` | Yes | Through CSV | Only those RDM wrote in readable form. Export from RDM without a master key |
| mRemoteNG `confCons.xml` | Yes | Yes | Yes, also with a custom password. Those from version 2.5 and older are not read |
| WinBox `.cdb` | Yes | Yes | Yes |
| CSV | Yes, you map the columns | Yes, you choose the columns | Yes |
| `.rdp` files | Yes | Yes | No |
| OpenSSH config | Yes | Yes | No |
| PuTTY `.reg` | Yes | No | No |

Exporting passwords asks for the master password again. For WinBox, use **Open** on the exported list: WinBox's own Import replaces the list it has.

### MikroTik

Enter the same address, port, user name and password as in WinBox, for example `192.0.2.1:8291`. Nothing has to be turned on in the router. RouterOS 6.45 or later is needed, and the account's group needs the `winbox` and `telnet` policies, which the standard groups have.

MikroTik does not document the WinBox protocol. RustGate uses the sign-in and encryption as published by [Margin Research](https://github.com/MarginResearch/mikrotik_authentication) and the message format as published by [Tenable](https://github.com/tenable/routeros). It then opens a terminal, like **New Terminal** in WinBox, and reads the lists through it. What to know:

- The panel runs a small script inside its own terminal. It ends with the connection and saves nothing on the router, but its first line stays in the account's console history, and the router logs the terminal as a `telnet` login from your address.
- Lists longer than 1000 entries are cut, so that a small router does not run out of memory. The log shows the newest 1000.
- A future RouterOS version may change the protocol. **Open in WinBox** and the API remain as alternatives.

The documented RouterOS API can be used instead: choose it under **Connection method**. It has its own port and must be turned on in the router:

```
/certificate add name=api common-name=router key-usage=tls-server
/certificate sign api
/ip service set api-ssl certificate=api disabled=no
```

## Security

- **Vault.** Connections, passwords and trusted identities are one file, encrypted with XChaCha20-Poly1305 under a key from Argon2id (64 MiB, 3 passes). Changing any byte makes it unreadable. A forgotten master password cannot be recovered.
- **Server identity.** SSH keys are pinned. RDP, RD Gateway and MikroTik API certificates must be trusted by your system or pinned by you. Until then the connection is closed before any password is sent. A changed identity shows a warning. On the WinBox port the router instead proves that it knows your password before RustGate sends anything but the user name.
- **FTP.** The password is sent only after TLS is on. RustGate never falls back to an unencrypted connection by itself; you have to choose that for the connection.
- **Websites.** Only `http` and `https` addresses are opened, in your browser.
- **Locking.** The windows are covered and stored passwords are dropped from memory. Sessions stay connected.
- **Terminal.** Remote programs cannot read or write your clipboard, and pasted text cannot carry hidden control characters.
- **Other programs.** Passwords are never passed to `mstsc` or WinBox, because other processes could read them.
- **Keyboard.** Keys are captured only inside RustGate and only while a remote desktop has focus. In full screen on Linux, all keys go to it until another window is used.
- **Copies.** The encrypted vault is copied once a day to `backups` beside it. A copy opens with the master password of its day; changing the master password deletes the older copies.

Limits: VNC, Telnet and plain FTP are not encrypted, and RustGate says so in the session. While a session is open, its password is in memory. The program is not code-signed, so SmartScreen will warn. It has had no independent security audit.

The vault is `%APPDATA%\RustGate\vault.rgvault`, on Linux `~/.local/share/RustGate/vault.rgvault`. For a portable copy, keep `vault.rgvault` next to the program.

## Building

On Windows, with Rust, Visual Studio Build Tools, CMake and Ninja: `cargo build --release`.
Copies straight between servers need a helper for each kind of server inside the program. `build/build-helpers.sh` builds the one for the system it runs on into the folder `helpers`. Set `RUSTGATE_HELPERS` to that folder, as a full path, when building RustGate. Without it everything works, but those copies go through your computer.

For Linux, on Linux, with CMake, squashfs-tools, `libasound2-dev` and `libxkbcommon-x11-0`: `build/build-linux.sh` writes `dist/RustGate-x86_64.AppImage`.
For Windows, on Linux, with `cargo-xwin`, clang, lld, CMake and Ninja: `build/build-windows.sh` writes `dist/RustGate.exe`. `build/installer.iss` makes the setup from it with [Inno Setup](https://jrsoftware.org/isinfo.php), on Windows.
Tests: `cargo test --workspace`. They start throwaway servers on loopback, including OpenSSH if it is installed.

On GitHub, every change is tested on Windows and Linux, and the program is started once on both. Pushing a tag such as `v0.7.0` builds and publishes a release with both programs. The results are on the branches `ci-reports` and `release-reports`.

## Layout

- `crates/core`: vault, connection model, trust store, import and export
- `crates/proto`: the engines for every protocol, without UI
- `crates/courier`: the helper that copies straight from server to server
- `crates/app`: the program

## Contributing and license

See [CONTRIBUTING.md](CONTRIBUTING.md), and [SECURITY.md](SECURITY.md) for security problems.

Licensed under either the [MIT license](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), as you prefer. [NOTICE](NOTICE) names the work RustGate builds on.

RustGate is not affiliated with Microsoft, MikroTik, Devolutions or any other maker of a product named here.
