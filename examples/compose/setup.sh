#!/bin/sh
# Writes the secrets that compose.yaml and shelter/config.toml name, and a
# principals file with a global admin, `admin`, whose password it prints.
# It hashes the password with htpasswd from the httpd image.
set -eu

cd "$( dirname "$0" )"

files='garage.env postgres-password shelter/database-url shelter/s3-credentials shelter/secret shelter/principals.toml'
for file in $files; do
  if [ -e "$file" ]; then
    printf 'error: %s exists already\n' "$file" >&2
    exit 1
  fi
done

random() { od -A n -t x1 -N "$1" /dev/urandom | tr -d ' \n'; }

password=$( random 16 )
hash=$( printf '%s' "$password" | docker run --rm --interactive --quiet httpd:2.4-alpine htpasswd -n -i -B -C 12 admin | cut -d : -f 2 )

# The containers read the files as users of their own, so the files are
# readable by everyone, in a directory that only its owner may enter.
chmod 700 .
umask 022

database=$( random 16 )
printf '%s\n' "$database" >postgres-password
printf 'postgres://shelter:%s@postgres/shelter\n' "$database" >shelter/database-url

key=GK$( random 12 )
secret=$( random 32 )
cat >garage.env <<EOF
GARAGE_RPC_SECRET=$( random 32 )
GARAGE_DEFAULT_BUCKET=shelter
GARAGE_DEFAULT_ACCESS_KEY=$key
GARAGE_DEFAULT_SECRET_KEY=$secret
EOF
cat >shelter/s3-credentials <<EOF
[default]
aws_access_key_id = $key
aws_secret_access_key = $secret
EOF

random 32 >shelter/secret

cat >shelter/principals.toml <<EOF
# The managed principals: robots that log in with a password, whose hash is
# kept here.

[[robot]]
name = "admin"
password_hash = "$hash"
admin = true
EOF

printf 'the password of admin: %s\n' "$password"
