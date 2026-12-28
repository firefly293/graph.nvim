# Security

## Reporting a problem

Please don't open a public issue. Use
[**Report a vulnerability**](https://github.com/firefly293/graph.nvim/security/advisories/new)
instead, which only the maintainer can see. Include the version
(`:checkhealth graph` shows it), your Neovim version and operating system, and
the steps or files that show the problem.

## Supported versions

Only the latest release gets security fixes. Versions before 0.9.2 have known
problems: a hostile project could run code on your machine. Please update.

## What counts

Opening a graph on a project you don't trust should be safe. Its files, file
names, links and `.graph.nvim.json` should never be able to run code, or change
files outside the project. Anything that breaks this is a security problem.

Settings you write yourself, in `setup()` or the global config, are trusted.
