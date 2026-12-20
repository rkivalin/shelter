# Security

## Reporting a vulnerability

Report a vulnerability in private, and not in an issue, a pull request or
a discussion, which everyone can read. On GitHub, under the Security tab
of the repository, "Report a vulnerability" opens a form that only you and
the maintainer see:
<https://github.com/rkivalin/shelter/security/advisories/new>.

A report helps most when it says:

- the version of shelter, as `shelter --version` prints it, and whether it
  runs from a package, the binary or the image;
- what an attacker can do, and what they need first, such as an account,
  a token or a place on the network;
- how to reproduce it: the requests, the commands or the configuration
  that show it, as small as they can be.

Leave out secrets, and the names and addresses of your own deployment,
unless they are part of the problem.

## Supported versions

Only the newest release is supported. A fix comes in a new release, and
not as a change to an older one: [Upgrading](doc/upgrading.md) says what
an upgrade needs.
