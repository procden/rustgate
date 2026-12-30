# Changelog

## 0.6.0

### Added
- RustGate for Linux, as an AppImage.
- Files go from one open connection to another, in any direction between SSH, SFTP, FTP and remote desktops: **Send to…** in a file pane and on copied files of a remote desktop, or drag them between sessions side by side. They pass through this computer, and go on after a connection broke. **Move** deletes the originals only when everything has arrived.
- Files of this computer can be sent to a remote desktop with **Send**, or by dropping them on it, and are pasted there with Ctrl+V.

### Fixed
- Num Lock and Pause are sent to remote desktops with the codes that servers expect.

## 0.5.0

### Added
- Sessions side by side: drag a tab to an edge, or use the split button. Up to six at once.
- The same server can be open in several tabs.
- **Display** menu in every session: resolution, size of text and icons, quality, zoom, font, colours, text encoding, window size.
- **Tools** menu in every session: screenshots, view only, typing the clipboard, recording a terminal, common server commands, network checks.
- RDP: local drives and folders can be shared with the server.
- RDP: files copied on the server can be downloaded by RustGate, many parts at once, with pause and resume, also after the connection broke.
- SFTP and FTP: large files are downloaded over several connections.
- Terminal: Persian, Arabic and Hebrew text, Windows-1256 and other encodings, choice of font.
- Tab completes paths in the address field of the file panes.

### Changed
- `/` opens the search. Inside a session it is Ctrl+Shift+K.

## 0.4.0

- Full screen, own windows, search over everything, SFTP and FTP, files beside a terminal, saved logins, templates, tunnels, jump hosts, network tools, backups.

## 0.3.0

- MikroTik connects through the WinBox port alone.
