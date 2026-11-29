"""Command line: run the server and manage paired iPhones, web sign-ins and connected coding agents."""

from __future__ import annotations

import argparse
import secrets
import sys

from .config import ConfigError, Settings
from .store import CodeKind, Store


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="relay-hub", description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("serve", help="Run the MCP endpoint, the Relay device API and the web UI")
    pair = commands.add_parser("pair-device", help="Create a one-time code to pair the Relay app")
    pair.add_argument("--name", default="iPhone", help="Label for the paired device")
    devices = commands.add_parser("devices", help="List paired devices")
    devices.add_argument("--all", action="store_true", help="Include revoked devices")
    revoke = commands.add_parser("revoke-device", help="Revoke a paired device's token")
    revoke.add_argument("device_id")
    web_login = commands.add_parser("web-login", help="Create a one-time code to sign in to the web UI")
    web_login.add_argument("--name", default="Browser", help="Label for the signed-in browser")
    web_sessions = commands.add_parser("web-sessions", help="List browsers signed in to the web UI")
    web_sessions.add_argument("--all", action="store_true", help="Include signed-out and expired browsers")
    end_session = commands.add_parser("revoke-web-session", help="Sign a browser out of the web UI")
    end_session.add_argument("session_id")
    agents = commands.add_parser("agents", help="List coding agents connected with OAuth")
    agents.add_argument("--all", action="store_true", help="Include disconnected and expired agents")
    disconnect = commands.add_parser("revoke-agent", help="Disconnect a coding agent")
    disconnect.add_argument("agent_id")
    commands.add_parser("generate-token", help="Print a random token for RELAY_HUB_MCP_TOKEN")
    args = parser.parse_args(argv)

    if args.command == "generate-token":
        print(secrets.token_hex(32))
        return 0
    try:
        settings = Settings.from_env(require_mcp_token=args.command == "serve")
    except ConfigError as error:
        print(f"relay-hub: {error}", file=sys.stderr)
        return 2
    store = Store(settings.database)

    if args.command == "serve":
        import uvicorn

        from .app import create_app

        uvicorn.run(create_app(settings, store), host=settings.host, port=settings.port, server_header=False)
    elif args.command == "pair-device":
        code, expires = store.create_pairing_code(args.name, settings.pairing_minutes)
        print(f"Pairing code: {code[:4]}-{code[4:]}")
        print(f"Valid until {expires.astimezone(settings.zone):%Y-%m-%d %H:%M %Z}. It works once.")
    elif args.command == "devices":
        for device in store.list_devices(include_revoked=args.all):
            state = "revoked" if device["revoked_at"] else f"last seen {device['last_seen_at'] or 'never'}"
            print(f"{device['id']}  {device['name']}  ({state})")
    elif args.command == "revoke-device":
        if not store.revoke_device(args.device_id):
            print("relay-hub: no active device with that id", file=sys.stderr)
            return 1
        print("Revoked. That iPhone must pair again.")
    elif args.command == "web-login":
        code, expires = store.create_pairing_code(args.name, settings.pairing_minutes, CodeKind.web)
        print(f"Sign-in code: {code[:4]}-{code[4:]}")
        print(f"Valid until {expires.astimezone(settings.zone):%Y-%m-%d %H:%M %Z}. It works once.")
        print("Open your Relay Hub address in a browser and enter the code.")
    elif args.command == "web-sessions":
        for session in store.list_web_sessions(include_ended=args.all):
            state = "signed out" if session["revoked_at"] else f"last used {session['last_seen_at']}"
            print(f"{session['id']}  {session['name']}  ({state})")
    elif args.command == "revoke-web-session":
        if not store.revoke_web_session(args.session_id):
            print("relay-hub: no signed-in browser with that id", file=sys.stderr)
            return 1
        print("Signed out. That browser needs a new sign-in code.")
    elif args.command == "agents":
        for agent in store.list_agent_grants(include_ended=args.all):
            state = "disconnected" if agent["revoked_at"] else f"last used {agent['last_used_at']}"
            print(f"{agent['id']}  {agent['name']}  ({state})")
    elif args.command == "revoke-agent":
        if not store.revoke_agent_grant(args.agent_id):
            print("relay-hub: no connected agent with that id", file=sys.stderr)
            return 1
        print("Disconnected. That agent has to sign in again.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
