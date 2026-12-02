#!/bin/sh
# Hand a television its Bazarr, Radarr, Sonarr or NZBGet address and API key (NZBGet: login) without typing them there.
#
#   tools/import-bazarr-link.sh [--app bazarr|radarr|sonarr|nzbget] SSH_HOST KEY_FILE URL
#   tools/import-bazarr-link.sh [--app APP] --dry-run KEY_FILE URL   (checks the file and the address, writes nothing)
#       (the app defaults to bazarr)
#
# For NZBGet KEY_FILE holds the login on one line, `username:password` (split at the first colon; a file
# with no colon is a password alone, and an empty file means a server with no login), and the JSON is
# {"url": ..., "username": ..., "password": ...}.
# KEY_FILE may be a process substitution, `<(ssh unraid ...)`, so a key never has to sit in a file.
# Builds {"url": ..., "api_key": ...} from KEY_FILE and writes it, over ssh's stdin, to
# /tmp/marquee-<app>-import.json on SSH_HOST, mode 0600, owned by the uid and group of the app's jail
# directory (/var/palm/jail/com.beb.plxnative, the owner of every file the app creates). The app runs
# jailed under that uid, not root, and refuses a file it does not own, so a root-owned file would be
# deleted unread. The key is never on a command line, in an environment variable or in this script's
# output. The app takes the file ONCE at its next start (sign in first; a signed-out start leaves it for
# the next one), stores the link in its sealed session record and deletes the file:
# rust-modules/plex/src/plex/session/link_import.rs. Restart the app after this.
set -eu

app=bazarr
if [ "${1:-}" = "--app" ]; then app=${2:?usage: --app bazarr|radarr|sonarr|nzbget}; shift 2; fi
case "$app" in bazarr|radarr|sonarr|nzbget) ;; *) echo "import-bazarr-link: unknown app" >&2; exit 1 ;; esac
dry=0
if [ "${1:-}" = "--dry-run" ]; then dry=1; shift; fi
if [ "$dry" = 1 ]; then
  keyfile=${1:?usage: import-bazarr-link.sh --dry-run KEY_FILE URL}; url=${2:?server URL}
else
  host=${1:?usage: import-bazarr-link.sh SSH_HOST KEY_FILE URL}; keyfile=${2:?key file}; url=${3:?server URL}
fi
remote=/tmp/marquee-$app-import.json
jail=/var/palm/jail/com.beb.plxnative

[ -r "$keyfile" ] || { echo "import-bazarr-link: no readable key file" >&2; exit 1; }
case "$(stat -c %a "$keyfile")" in
  *00) ;;
  *) echo "import-bazarr-link: the key file is readable by others; tighten it first (chmod 600)" >&2; exit 1 ;;
esac

# The JSON goes to stdout only; the key is read from the file inside python, never passed as an argument.
payload() {
  python3 -c '
import json, sys
app, url, path = sys.argv[1:4]
text = open(path).read().strip()
if app == "nzbget":
    user, sep, password = text.partition(":")
    if not sep:
        user, password = "", text
    if any(not c.isprintable() for c in text):
        sys.exit("import-bazarr-link: the key file does not hold one login")
    out = {"url": url, "username": user, "password": password}
else:
    if not text or any(c.isspace() or not c.isprintable() for c in text):
        sys.exit("import-bazarr-link: the key file does not hold one key")
    out = {"url": url, "api_key": text}
sys.stdout.write(json.dumps(out))
' "$app" "$url" "$keyfile"
}

if [ "$dry" = 1 ]; then
  bytes=$(payload | wc -c)
  echo "import-bazarr-link: ok, $bytes bytes would be written to $remote"
  exit 0
fi

# The owner is read off the jail directory on the set, never hard-coded: the uid is assigned at install.
# `rm -f` first so a planted link or a stale file of another owner is replaced, not written through.
# A failed stat or chown removes the file rather than leaving a key behind.
payload | ${SSH:-ssh} "$host" "umask 077; rm -f $remote; cat > $remote && \
own=\$(stat -c %u:%g $jail) && chown \"\$own\" $remote && chmod 600 $remote || { rm -f $remote; exit 1; }"
echo "import-bazarr-link: wrote $remote on $host; restart the app to take it"
