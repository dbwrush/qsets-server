# Running QSets with Docker, and moving the existing database

## What you need

- A Linux host with Docker and the Compose plugin.
- A DNS name pointing at the host (for example `qsets.teenbiblequiz.com`).
- Either a reverse proxy you already run, or the bundled Caddy (automatic HTTPS; ports 80 and 443 free).

## First start

```sh
git clone https://github.com/dbwrush/qsets-server.git && cd qsets-server
cp deploy/.env.example .env
$EDITOR .env          # set POSTGRES_PASSWORD, PUBLIC_BASE_URL, DOMAIN, ADMIN_PASSWORD
chmod 600 .env
```

`POSTGRES_PASSWORD`: letters and digits only (`openssl rand -hex 24`).
`ADMIN_PASSWORD` must be a strong password; the server refuses weak ones.

Start only the database first, so the existing data can be loaded before the app creates anything:

```sh
docker compose up -d db
```

## Loading the existing database (keeps every account)

You will be given a file such as `qsets-db-YYYYMMDD-HHMM.sql.gz`. It contains every user's
email address and password hash, so keep it private and delete it when you are done.

```sh
zcat qsets-db-*.sql.gz | docker compose exec -T db psql -v ON_ERROR_STOP=1 -q -U qsets -d qsets
```

It ends with a `setval` table and no errors. Then start everything:

```sh
docker compose up -d                      # behind your own reverse proxy (app is on 127.0.0.1:3000)
# or, with the bundled Caddy:
docker compose --profile caddy up -d
```

Check: `curl -fsS http://127.0.0.1:3000/api/health` returns `{"ok":true}`, and signing in with an
existing account works. Accounts, tiers, pools and the audit log all come across. Everyone is
signed out once, because sessions are tied to the old hostname.

If you use your own reverse proxy: forward to `127.0.0.1:3000`, send `X-Forwarded-For`, and
keep `TRUST_PROXY=true`, `COOKIE_SECURE=true`.

## Updates

Images are built by GitHub on every push to `main` and published to
`ghcr.io/dbwrush/qsets-server` (`latest`, plus a short-commit tag for pinning).

```sh
docker compose pull && docker compose up -d
```

Database migrations run automatically at start-up.

## Backups

The `backup` service writes a compressed dump to `./backups` daily and keeps the last 14.
Copy them somewhere off the host as well. To restore, load a dump the same way as above into an
empty database (`docker compose down -v` wipes the volume first).

## Email

Verification and password-reset emails need `SMTP_*` set in `.env`. Without them the messages
are only written to the app log. The old server had none configured.

## What does not move

"Your files" question sets and the installed offline app are stored by the browser per website
address, so users start with none on the new address. Nothing on the server is involved.

## Cutover checklist

1. Trial run: do everything above on the new host with a copy of the dump; sign in; click around.
2. Pick a time. Stop the old server (`systemctl stop qsets-server`) so no new accounts or changes are lost.
3. Take a fresh dump on the old server, load it into the new host (wipe the trial data first).
4. Point DNS / the reverse proxy at the new host and check sign-in.
5. On `qsets.dbwrush.com`, redirect everything (keeping the path) to the new address with a 301.
