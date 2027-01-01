"""Line-oriented adapter to Moon-Image's installed renderer. stdin EOF cancels."""
import json
import os
import sys
import threading

sys.path.insert(0, os.getcwd())
import moon_image_mcp as worker


def emit(**event):
    if "params" in event:
        progress = event["params"]
        print(json.dumps({"progress": progress["progress"], "total": progress["total"],
                          "stage": progress["message"]}), flush=True)
        return
    result = event["result"]
    text = result["content"][0]["text"]
    if result["isError"]:
        print(json.dumps({"error": text.split(" Do not substitute")[0]}), flush=True)
    else:
        # The existing MCP renderer records the path after its show_image hint.
        path = text.partition("message: ")[2]
        print(json.dumps({"path": path}), flush=True)


prompt = json.loads(sys.stdin.buffer.readline())
stop = threading.Event()


def cancel_on_close():
    os.read(0, 1)
    stop.set()


threading.Thread(target=cancel_on_close, daemon=True).start()
worker.emit = emit
worker.render(1, {"arguments": {"prompt": prompt}, "_meta": {"progressToken": 1}}, stop)
