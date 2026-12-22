# Docker Compose

Run Canary Wallet with Docker Compose on any Docker host (a home server,
a VM, Incus, Proxmox), connected to an Electrum server you already run, such as
Fulcrum or electrs.

The setup is two containers from Docker Hub:

- `schjonhaug/canary-backend`: the Rust service. It watches your wallets
  through Electrum and sends notifications. It stores everything in one data
  folder.
- `schjonhaug/canary-frontend`: the web UI. It is the only published port
  and forwards `/api` calls to the backend over the Compose network.

Both images are built for `amd64` and `arm64`.

## Set up

1. Copy [`docker-compose/docker-compose.yml`](docker-compose/docker-compose.yml)
   and [`docker-compose/.env.example`](docker-compose/.env.example) into an
   empty folder on the host, and rename `.env.example` to `.env`.
   It will hold secrets, so run `chmod 600 .env`.
2. Fill in `.env`:
   - `CANARY_ELECTRUM_URL`: your Electrum server's address as seen from the
     container, e.g. `tcp://192.168.1.10:50001` or `ssl://fulcrum.lan:50002`.
     `localhost` means the container itself, not the host.
   - `CANARY_FRONTEND_URL`: the exact URL you will open Canary at. The
     backend refuses API calls from any other origin, so a mismatch shows up
     as a login that does not work.
   - `CANARY_JWT_SECRET`: `openssl rand -hex 32`.
   - `CANARY_ADMIN_PASSWORD`: the password for the `admin@local` account.
3. Create the data folder, owned by the container user (UID 1000):

   ```bash
   mkdir data && sudo chown 1000:1000 data
   ```

4. Start it:

   ```bash
   docker compose up -d
   docker compose logs -f backend   # expect "Connected to Electrum server" (or "Successfully reconnected")
   ```

5. Open `CANARY_FRONTEND_URL` and sign in as `admin@local`.

## Moving from Umbrel

Canary keeps its state in a single folder (a SQLite database under a
per-network subfolder, e.g. `mainnet/`). To keep your wallets, alert rules and
notification settings, stop Canary on Umbrel and copy the contents of
`~/umbrel/app-data/canary/data/` into `./data`. Then run
`sudo chown -R 1000:1000 data` and start the stack. On startup the admin
password from `.env` replaces the old one, and old sessions are signed out.

## Security

On Umbrel, Umbrel's own login screen sits in front of Canary. Here, Canary's
admin password is the only protection. Keep port 3000 on your LAN or VPN. If
you expose it, put a reverse proxy with TLS in front (Caddy, Traefik, nginx)
and set `CANARY_FRONTEND_URL` to the public `https://` URL.

The backend container runs as UID 1000. It needs outbound access to your
Electrum server and whatever notification services you configure (ntfy,
Telegram, Nostr relays, webhooks). It also fetches exchange rates from
`api.coingecko.com` automatically; if you block that, fiat values stop
updating.

## Updating

Set `CANARY_VERSION` in `.env` to the new release tag and run:

```bash
docker compose pull && docker compose up -d
```

Database migrations run automatically on startup. Back up `./data` first.

To follow new releases without editing `.env`, set `CANARY_VERSION=latest`. The
same command then moves you to the newest release. A pinned version is the
safer default: you choose when the database is migrated, and an older version
may not work with a database that a newer one has migrated.

## Backups

Stop the stack (`docker compose stop`) and copy `./data`. It holds the
database, including the Nostr sender key, so treat backups as sensitive.
