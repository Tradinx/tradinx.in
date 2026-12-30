#!/bin/sh
# Writes contract/cirrus.json: the parts of the public Cirrus API description
# that TradinX uses, without descriptions and examples.
# Needs curl and python3. Pass a file name to read a saved copy instead.
set -eu

dir=$(cd "$(dirname "$0")" && pwd)
source_url="https://api.cirrus.trade/v1/openapi.json"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

if [ "$#" -gt 0 ]; then
    cp "$1" "$work/openapi.json"
else
    curl -fsSL --proto '=https' --max-time 120 -o "$work/openapi.json" "$source_url"
fi

python3 -I - "$work/openapi.json" "$work/cirrus.json" "$source_url" <<'PY'
import datetime
import json
import re
import sys

source, target, url = sys.argv[1:]
with open(source, encoding="utf-8") as file:
    api = json.load(file)

PATHS = {
    "/.well-known/oauth-authorization-server": ["get"],
    "/v1/oauth/token": ["post"],
    "/v1/user/profile": ["get"],
    "/v1/accounts": ["get"],
    "/v1/instruments/{instrument_token}": ["get"],
    "/v1/orders": ["post"],
    "/v1/orders/{order_id}": ["get", "delete"],
    "/v1/positions/exit": ["post"],
    "/v1/portfolio/refresh": ["post"],
    "/v1/portfolio/{kind}": ["get"],
    "/v1/stream": ["get"],
    "/v2/market/calendar": ["get"],
}
SCHEMAS = """
AccountMissingField AccountReadiness AccountUpdates AccountView CalendarEvent
ErrorBody ErrorCode ErrorResponse ErrorStatus EventType ExitRequest HoldingRow MissingCode
OAuthErrorCode
OAuthErrorResponse OAuthGrantType OAuthServerMetadata OAuthTokenRequest
OAuthTokenResponse OrderData OrderInput OrderState OrderTag OrderType
PartResult PlaceOrdersRequest PortfolioAccountData PortfolioData PortfolioKind
PortfolioMissing PositionRow Product Side SliceReason SliceResult SliceStatus
SnapshotData SnapshotKind SplitFrom StreamAccount StreamAuth StreamError
StreamErrorCode StreamHello StreamMissing StreamOrderUpdate StreamPortfolio
StreamResync StreamSnapshot StreamSnapshotDone StreamSubscribe SuccessStatus
Success_AccountList Success_AmendResult Success_CalendarResult
Success_ExitResult
Success_InstrumentRow Success_OrderData Success_PlaceOrdersResponse
Success_PortfolioRefresh Success_PortfolioResponse Success_UserProfile
""".split()
DROPPED = ("description", "example", "examples", "title", "summary")


def clean(node, is_names=False):
    """Drops texts and extensions. Keys of `properties` are field names."""
    if isinstance(node, list):
        return [clean(item) for item in node]
    if not isinstance(node, dict):
        return node
    return {
        key: clean(value, key == "properties")
        for key, value in node.items()
        if is_names or (key not in DROPPED and not key.startswith("x-"))
    }


def operation(path, method):
    found = api["paths"][path][method]
    kept = {k: found[k] for k in ("parameters", "requestBody") if k in found}
    kept["responses"] = {
        code: answer
        for code, answer in found["responses"].items()
        if code in ("200", "202")
    }
    return clean(kept)


def error_statuses():
    """The status of each error code, from the table in the description."""
    codes = api["components"]["schemas"]["ErrorCode"]
    rows = re.findall(r"^\| `(\w+)` \| (\d{3}) \|", codes["description"], re.M)
    found = {code: int(status) for code, status in rows}
    missing = sorted(set(codes["enum"]) - set(found))
    if missing:
        sys.exit(f"no status for the error codes {missing}")
    return found


contract = {
    "source": url,
    "error_statuses": error_statuses(),
    "version": api["info"]["version"],
    "date": datetime.date.today().isoformat(),
    "paths": {
        path: {method: operation(path, method) for method in methods}
        for path, methods in PATHS.items()
    },
    "schemas": {
        name: clean(api["components"]["schemas"][name]) for name in SCHEMAS
    },
}
with open(target, "w", encoding="utf-8") as file:
    json.dump(contract, file, indent=1, sort_keys=True)
    file.write("\n")
PY

mv "$work/cirrus.json" "$dir/cirrus.json"
