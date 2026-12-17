# Upgrading

## Versions

A version of shelter is `1.N`, where N counts the commits of shelter, so
versions only go up, though not one by one. The first number goes up only
when a registry can't upgrade without changing its setup, such as a setting
that is renamed or a newer PostgreSQL that it needs.

The notes of each release, on its [GitHub
release](https://github.com/rkivalin/shelter/releases) and in its signed
tag, list under Upgrading what an upgrade to it asks of an operator. A
release without that section asks nothing: installing it is the upgrade.

The image is tagged with the version of each release, such as `1.37`, with
its first number, `1`, and `latest`. `1` takes every release that needs no
change of setup, and `latest` every release.

## Upgrading an instance

1. Read the notes of the releases since the one that runs, for what they
   list under Upgrading.
2. Install the new release:
   - Debian and Ubuntu: `sudo apt install ./shelter_1.40-1_amd64.deb`,
     which restarts the unit if it runs. An example configuration that
     changed doesn't replace the one in `/etc/shelter` that was edited:
     the package manager asks.
   - Arch Linux: `sudo pacman -U shelter-1.40-1-x86_64.pkg.tar.zst`, then
     `sudo systemctl restart shelter`.
   - The binary: replace `/usr/bin/shelter`, then restart the unit.
   - The image: pull the new one and create the container anew, as with
     `docker compose pull && docker compose up --detach`.
3. The new version migrates the database when it starts, and logs `the
   database schema is up to date` once it has.

## Several instances

Upgrade the instances one at a time. The first to start migrates the
database, and the others go on serving meanwhile, unless the notes of the
release say otherwise. An instance of the older version doesn't start
again, though, on a database that a newer version has migrated: once one
instance runs the new version, upgrade the others before they restart for
any other reason.

## A read-only database

shelter can't migrate a read-only database, so a version with migrations
that the database lacks doesn't start on one: not on a standby, and not on
a database to fall back to. Upgrade while the primary takes writes. Its
standbys get the migrations through replication.

## Going back

An older version doesn't start on a database that a newer version has
migrated. Going back to it takes the database as it was before the
upgrade, so back the database up before an upgrade, and restore it with
what [Backups](production.md#backups) says about the bucket in mind.
