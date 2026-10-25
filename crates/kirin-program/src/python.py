"""Private process transport, not a sandbox. Static SDK declarations are not executed."""
import ast
import asyncio
import inspect
import json
import math
import os
import sys
import threading
import traceback

_wire = sys.stdout
_write_lock = threading.Lock()


def _send(message):
    with _write_lock:
        _wire.write(json.dumps(message, allow_nan=False, ensure_ascii=True) + "\n")
        _wire.flush()


class ToolCallError(Exception):
    def __init__(self, name, message):
        super().__init__(message)
        self.toolName = name


def _check_json(value, ancestors=None):
    # json.dumps alone coerces keys, tuples and subclasses, and accepts NaN.
    # Reject those changes before assigning an ID or crossing the host boundary.
    if ancestors is None:
        ancestors = set()
    kind = type(value)
    if value is None or kind is bool:
        return
    if kind is str:
        value.encode("utf-8", errors="strict")
        return
    if kind is int and abs(value) <= 2**53 - 1:
        return
    if kind is float and math.isfinite(value):
        return
    if kind not in (list, dict) or id(value) in ancestors:
        raise ValueError("tool arguments must be lossless JSON")
    ancestors.add(id(value))
    try:
        if kind is dict:
            for key, item in value.items():
                if type(key) is not str:
                    raise ValueError("tool argument keys must be strings")
                _check_json(key, ancestors)
                _check_json(item, ancestors)
        else:
            for item in value:
                _check_json(item, ancestors)
    finally:
        ancestors.remove(id(value))


class _Output:
    def write(self, text):
        if text:
            # Keep individual protocol messages bounded, including ASCII escapes.
            for offset in range(0, len(text), 8192):
                _send({"type": "output", "text": text[offset:offset + 8192]})
        return len(text)

    def flush(self):
        pass


async def _main(start):
    # Interpreter startup may synthesize locale variables. Expose exactly the
    # checked host selection, including an empty map, before evaluating user code.
    os.environ.clear()
    os.environ.update(start["environment"])
    loop = asyncio.get_running_loop()
    pending = {}
    sequence = 0
    names = frozenset(start["names"])

    def receive(message):
        future = pending.pop(message["id"], None)
        if future is not None and not future.done():
            future.set_result(message)

    def read_responses():
        try:
            for line in sys.stdin:
                message = json.loads(line)
                loop.call_soon_threadsafe(receive, message)
        except (RuntimeError, ValueError):
            pass  # Host closes/kills this process when the run ends.

    threading.Thread(target=read_responses, daemon=True).start()

    class Tools:
        def __getitem__(self, name):
            if name not in names:
                raise ToolCallError(name, "tool is not declared in this program")

            async def call(args):
                nonlocal sequence
                try:
                    if type(args) is not dict:
                        raise ValueError("tool arguments must be an object")
                    _check_json(args)
                except (ValueError, TypeError, RecursionError) as error:
                    raise ToolCallError(name, str(error)) from None
                sequence += 1
                call_id = sequence
                future = loop.create_future()
                pending[call_id] = future
                try:
                    _send({"type": "call", "id": call_id, "name": name, "arguments": args})
                    response = await future
                finally:
                    pending.pop(call_id, None)
                if not response["ok"]:
                    raise ToolCallError(name, response["error"])
                return response["value"]

            return call

        def __getattr__(self, name):
            if name.startswith("_"):
                raise AttributeError(name)
            return self[name]

    sys.stdout = _Output()
    namespace = {"tools": Tools(), "ToolCallError": ToolCallError, "__name__": "__kirin_program__"}
    try:
        compiled = compile(start["code"], "<kirin-program>", "exec", flags=ast.PyCF_ALLOW_TOP_LEVEL_AWAIT)
        result = eval(compiled, namespace)
        if inspect.isawaitable(result):
            await result
    except BaseException as error:
        _send({"type": "failed", "error": "".join(traceback.format_exception_only(type(error), error)).strip()})
    else:
        _send({"type": "done"})


asyncio.run(_main(json.loads(sys.stdin.readline())))
