# Security policy

## Reporting a problem

Please do not open a public issue for a security problem. Report it privately through [GitHub's private vulnerability reporting](https://github.com/ykuwai/vuna/security/advisories/new) instead.

Include what an attacker could do, the steps to reproduce it, and the vuna version or commit. You will get an answer as soon as possible, and a fix is released before the problem is made public.

## What counts

The parts that matter most are the built-in MCP server (it listens on `127.0.0.1` and needs a token), the handling of media files, which may come from anywhere, and anything that could read, change or delete files outside what you asked vuna to do.

Only the latest release and `main` get security fixes.
