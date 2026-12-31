# Changelog

## Unreleased

### Added
- **Agents** above a terminal lists the AI agents on that server: Claude Code, Codex, Gemini CLI, OpenCode, Aider, Goose, Cursor, Copilot, Amp and Qwen Code. For Claude Code it shows whether it works, is done or needs you, with the model, the length of the conversation and the cost. One click leads to an agent in tmux, screen, the background or the same tab. Only the account you signed in with is looked at, over the open connection, and nothing is installed or changed on the server.

## 0.7.1

### Added
- Connections and folders can be put into any order: drag them, and a line shows where they will be. A folder can also be dragged into another one. **Alt+Up** and **Alt+Down** do the same with the keyboard, and **Sort what is in it by name** in the menu of a folder goes back.
- Two buttons above the list expand or collapse all folders.

### Changed
- Folders in the list are closed at first, and stay as you leave them until RustGate is closed. A green dot on a closed folder tells that a session in it is open.

## 0.7.0

### Added
- A setup for Windows. It installs RustGate for one user, without an administrator, with an entry in the start menu, and can remove it again.
- RustGate updates itself: it looks for a new version once a day, shows what is new, and downloads, checks and installs it when you say so. **Settings**, **About and updates** can turn off the looking.
- Files between SSH, SFTP and remote desktops go straight from one server to the other. They no longer pass through this computer, and the copy goes on when RustGate is closed. If the servers do not reach each other, the files go through this computer as before. **Send to…** offers both ways for each copy, and **Settings**, **Files** has the one it starts with.
- **Edit what you are typing** in a terminal (Ctrl+Shift+E): the command, or the message to a program, opens in a text field where you can click, select, copy and undo. Then send it, or put it back without sending.
- A text editor for files on a server: line numbers, colours, find and replace, go to a line, and right order of Persian text. **Edit**, **A file on this server…** opens one from the terminal by typing a part of its name; it also creates new files.
- Terminals have a scroll bar. It marks where a search found something; a click on a mark goes there. A button leads back to the newest line.

### Changed
- The tab in use is tinted and framed, and is easy to find among many.
- For Windows there is now the setup instead of a single program. It finds the vault you already have.
- The program is larger, because it contains the helper that runs on the servers during such a copy.

### Fixed
- The window starts in the middle of the screen, and all of it is visible on small or enlarged screens.

## 0.6.0

### Added
- RustGate for Linux, as an AppImage.
- Files go from one open connection to another, in any direction between SSH, SFTP, FTP and remote desktops: **Send to…** in a file pane and on copied files of a remote desktop, or drag them between sessions side by side. They pass through this computer, and go on after a connection broke. **Move** deletes the originals only when everything has arrived.
- Files of this computer can be sent to a remote desktop with **Send**, or by dropping them on it, and are pasted there with Ctrl+V.
- A built-in font for Persian and Arabic in terminals, Vazir Code, in which every letter fills its cell exactly.
- Terminal: a double click selects a whole web address, Shift and a click extend the selection, Alt marks a block, and the text scrolls while the mouse is above or below it.
- Terminal: settings to start Persian lines at the right edge, and to keep the mouse for selecting text.

### Changed
- Terminal: the direction of Persian text follows the whole paragraph, also where it was wrapped or begins with an English word. Paths, addresses and names of files keep their order inside it.
- Persian names of files and connections are shown in the right order everywhere.
- Text is selected from the first movement of the mouse. It stays selected while a program draws its screen again, and nothing moves while the button is down.
- Dragging the mouse is reported to programs that ask for it, such as tmux and vim. Others get a hint that Shift selects text.

### Fixed
- The last letter of a line could be missed when selecting to the right edge.
- Persian letters stay joined where the colour changes within a word.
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
