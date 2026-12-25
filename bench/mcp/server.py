"""An MCP server on standard input and output that answers at once.

    python3 server.py TOOLS START_DELAY_SECONDS
"""

import json
import sys
import time

count, delay = int(sys.argv[1]), float(sys.argv[2])
time.sleep(delay)
TOOLS = [
    {
        "name": f"shelf_{index:02d}",
        "description": f"Reads a record from shelf {index} of the archive and returns its title, state, owner, labels and "
        "last comments. Use it when a person names a record on this shelf.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "The record's id, as the person wrote it"},
                "fields": {"type": "array", "items": {"type": "string"}, "description": "Which fields to return; all when left out"},
                "limit": {"type": "integer", "description": "The most comments to return"},
            },
            "required": ["id"],
        },
    }
    for index in range(count)
]


def answer(message: dict) -> dict:
    method = message.get("method")
    if method == "initialize":
        return {"result": {"protocolVersion": message["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "bench", "version": "1"}}}
    if method == "tools/list":
        return {"result": {"tools": TOOLS}}
    if method == "tools/call":
        shelf = message["params"]["name"].removeprefix("shelf_")
        return {"result": {"content": [{"type": "text", "text": f"shelf {shelf}, record {message['params']['arguments'].get('id')}: on loan"}]}}
    return {"error": {"code": -32601, "message": "Method not found"}}


for line in sys.stdin:
    message = json.loads(line)
    if "id" in message:
        print(json.dumps({"jsonrpc": "2.0", "id": message["id"], **answer(message)}), flush=True)
