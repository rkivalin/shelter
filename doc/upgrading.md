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

The image is tagged with the version of each release, with its first
number, `1`, and with `latest`. `1` takes every release that needs no
change of setup, and `latest` every release.

## Upgrading an instance

1. Read the notes of the releases since the one that runs, for what they
   list under Upgrading.
2. Check the configuration with the new release, while the old one goes on
   serving, as below.
3. Install the new release:
   - Debian and Ubuntu: `sudo apt install ./shelter_<version>-1_amd64.deb`,
     which restarts the unit if it runs. An example configuration that
     changed doesn't replace the one in `/etc/shelter` that was edited:
     the package manager asks.
   - Arch Linux: `sudo pacman -U shelter-<version>-1-x86_64.pkg.tar.zst`,
     then `sudo systemctl restart shelter`.
   - The binary: replace `/usr/bin/shelter`, then restart the unit.
   - The image: pull the new one and create the container anew, as with
     `docker compose pull && docker compose up --detach`.
4. The new version migrates the database when it starts, and logs `the
   database schema is up to date` once it has.

### Checking the configuration first

`shelter config-check` finds a setting that the new release doesn't take,
or a file that it can't read, without starting ([Checking the
configuration](configuration.md#checking-the-configuration)). A restart
stops the old process before the new one reads the configuration, so run
the check of the new release before the restart:

- Debian and Ubuntu, where installing the package restarts the unit, with
  the binary from the package:

  ```sh
  dpkg-deb --extract shelter_<version>-1_amd64.deb new
  sudo ./new/usr/bin/shelter config-check
  ```

- Arch Linux: `sudo shelter config-check` between `pacman` and the restart.
- The binary: `sudo ./shelter config-check` in the unpacked archive.
- The image: `docker compose run --rm --no-deps shelter config-check`
  between `docker compose pull` and `docker compose up`, or `docker run`
  with the new image and the volume of the old container.

If it logs an error, change the configuration and check again before going
on. The check doesn't connect to the database, so it can't say whether the
migrations will apply.

The new version makes the same checks when it starts, before it migrates the
database. A mistake that they find stops it with the database as it was, and
the old version still starts on it.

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
