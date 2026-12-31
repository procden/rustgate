# Security

## Reporting a problem

Please do not open a public issue for a security problem. Use **Security**, **Report a vulnerability** on the project's GitHub page. Say which version you use, what happens and how to repeat it.

Never include real passwords, vault files, private keys or addresses of your servers.

Only the newest release gets fixes.

## What RustGate protects

- The vault file against someone who has a copy of it but not the master password.
- Passwords against a server that is not the one you approved before.
- Your computer against a remote server: file names, terminal output and clipboard content are treated as hostile.

- Updates against changes on the way: they come only from the releases of this project on GitHub over HTTPS, and are installed only if they have the checksum GitHub tells. They are not signed separately, so whoever can publish releases of this project can also publish an update.
- Copies straight between two servers against others on the way and against other servers: both sides prove that they belong to the same copy, and the temporary key for it can start nothing else.

## What it does not protect

- Against malicious programs that run under your Windows account while RustGate is unlocked.
- Files from an administrator of a server they are copied to or from, who can read everything there anyway.
- VNC, Telnet and plain FTP connections, which are not encrypted. RustGate says so in the session.

There has been no independent security audit.
