// Private trusted-interpreter transport. This does not restrict Node.js authority.
import { stripTypeScriptTypes } from 'node:module';
import { createInterface } from 'node:readline';
import { writeSync } from 'node:fs';
import { format, types } from 'node:util';

// Capture transport and JSON intrinsics before evaluating the program.
const stringify = JSON.stringify;
const parse = JSON.parse;
const ownKeys = Reflect.ownKeys;
const descriptor = Object.getOwnPropertyDescriptor;
const prototype = Object.getPrototypeOf;
const arrayIsArray = Array.isArray;
const objectCreate = Object.create;
const defineProperty = Object.defineProperty;
const setPrototypeOf = Object.setPrototypeOf;
const objectPrototype = Object.prototype;
const arrayPrototype = Array.prototype;
const numberFinite = Number.isFinite;
const objectIs = Object.is;
const bufferFrom = Buffer.from;
const isArrayBufferView = types.isArrayBufferView;
const ByteView = Uint8Array;
const arrayFrom = Array.from;
const wait = Atomics.wait;
const pause = new Int32Array(new SharedArrayBuffer(4));
const AsyncFunction = (async function () {}).constructor;
const wire = (message) => {
    // Transport envelopes must not inherit a user-installed toJSON hook.
    setPrototypeOf(message, null);
    const line = Buffer.from(stringify(message) + '\n');
    if (line.length > 1024 * 1024) throw Error('program protocol frame limit exceeded');
    for (let offset = 0; offset < line.length;) {
        try {
            const written = writeSync(1, line, offset);
            offset += written;
            if (written === 0) wait(pause, 0, 0, 1);
        } catch (error) {
            // Node can expose a nonblocking stdout pipe. Preserve the partial
            // frame and let the host drain it before retrying; reporting a new
            // error frame here would corrupt the unfinished JSON line.
            if (error.code === 'EINTR') continue;
            if (error.code !== 'EAGAIN' && error.code !== 'EWOULDBLOCK') throw error;
            wait(pause, 0, 0, 1);
        }
    }
};

class ToolCallError extends Error {
    constructor(toolName, message) {
        super(message);
        this.name = 'ToolCallError';
        this.toolName = toolName;
    }
}

// Snapshot own data properties without invoking getters or serialization hooks.
// Shared references are valid; cycles, sparse arrays and lossy values are not.
function snapshot(value, ancestors = new Set(), depth = 0) {
    if (depth > 64) throw Error('JSON nesting limit exceeded');
    if (value === null || typeof value === 'boolean' || typeof value === 'string') {
        if (typeof value === 'string' && !value.isWellFormed()) throw Error('invalid Unicode string');
        return value;
    }
    if (typeof value === 'number' && numberFinite(value) && !objectIs(value, -0)) return value;
    if (typeof value !== 'object' || ancestors.has(value)) throw Error('value must be lossless JSON');
    const array = arrayIsArray(value);
    const proto = prototype(value);
    if (array ? proto !== arrayPrototype : proto !== objectPrototype && proto !== null) throw Error('plain JSON object or array required');
    const keys = ownKeys(value);
    const result = array ? setPrototypeOf([], null) : objectCreate(null);
    if (array && keys.length !== value.length + 1) throw Error('dense JSON array required');
    ancestors.add(value);
    try {
        for (const key of keys) {
            if (array && key === 'length') continue;
            if (typeof key !== 'string' || !key.isWellFormed()) throw Error('JSON string keys required');
            if (array && (!/^(0|[1-9][0-9]*)$/.test(key) || Number(key) >= value.length)) throw Error('array properties are not JSON');
            const item = descriptor(value, key);
            if (!item?.enumerable || !('value' in item)) throw Error('JSON own enumerable data properties required');
            // defineProperty avoids the special __proto__ setter on arrays.
            defineProperty(result, key, {value:snapshot(item.value, ancestors, depth + 1), enumerable:true, writable:true, configurable:true});
        }
    } finally { ancestors.delete(value); }
    return result;
}

const lines = createInterface({input:process.stdin, crlfDelay:Infinity});
const pending = new Map();
let startResolve;
const startPromise = new Promise(resolve => { startResolve = resolve; });
let started = false;
lines.on('line', line => {
    try {
        const message = parse(line);
        if (!started) { started = true; startResolve(message); return; }
        const task = pending.get(message.id);
        if (!task) return;
        pending.delete(message.id);
        if (!message.ok) { task.reject(new ToolCallError(task.name, message.error)); return; }
        try {
            // Reject integers that the JS parser would silently round. Node 24
            // exposes the original numeric token through the reviver context.
            const exact = parse(line, (key, value, context) => {
                if (typeof value === 'number' && (!numberFinite(value) || objectIs(value,-0) ||
                    (/^-?[0-9]+$/.test(context.source) && BigInt(context.source) !== BigInt(value)))) {
                    throw Error('tool result cannot be represented losslessly in JavaScript');
                }
                return value;
            });
            task.resolve(exact.value);
        } catch (error) { task.reject(new ToolCallError(task.name, String(error.message))); }
    } catch (error) { wire({type:'failed',error:String(error.message)}); }
});
const start = await startPromise;
for (const name of Object.keys(process.env)) delete process.env[name];
Object.assign(process.env, start.environment);
let sequence = 0;
const tools = objectCreate(null);
for (const name of start.names) {
    Object.defineProperty(tools, name, {enumerable:true, value:async (arguments_) => {
        let argumentsSnapshot;
        try {
            if (arguments_ === null || typeof arguments_ !== 'object' || arrayIsArray(arguments_)) throw Error('tool arguments must be an object');
            argumentsSnapshot = snapshot(arguments_);
        } catch (error) { throw new ToolCallError(name, String(error.message)); }
        const id = sequence + 1;
        return new Promise((resolve, reject) => {
            pending.set(id, {name,resolve,reject});
            try { wire({type:'call',id,name,arguments:argumentsSnapshot}); sequence = id; }
            catch (error) { pending.delete(id); reject(new ToolCallError(name,String(error.message))); }
        });
    }});
}
Object.freeze(tools);
const output = bytes => {
    for (let offset = 0; offset < bytes.length; offset += 8192) {
        const chunk = arrayFrom(bytes.subarray(offset, offset + 8192));
        // Arrays must not inherit a program-installed serialization hook.
        setPrototypeOf(chunk, null);
        wire({type:'output_bytes',bytes:chunk});
    }
};
const writeOutput = (chunk, encoding, callback) => {
    // Encoding belongs to the write boundary; the host owns UTF-8 decoding so
    // split scalars and incomplete tails survive process termination.
    if (typeof chunk === 'string') output(bufferFrom(chunk, typeof encoding === 'string' ? encoding : 'utf8'));
    else if (isArrayBufferView(chunk)) output(new ByteView(chunk.buffer, chunk.byteOffset, chunk.byteLength));
    else throw new TypeError('stdout chunk must be a string or ArrayBuffer view');
    if (typeof encoding === 'function') encoding();
    if (typeof callback === 'function') callback();
    return true;
};
process.stdout.write = writeOutput;
console.log = (...values) => writeOutput(format(...values) + '\n');
console.info = console.log;
console.debug = console.log;
let rejected = false;
process.on('unhandledRejection', error => { rejected = true; wire({type:'failed',error:String(error)}); });
try {
    const prefix = 'async function __kirin_program__() {\n';
    const stripped = stripTypeScriptTypes(prefix + start.code + '\n}', {mode:'strip'});
    const body = stripped.slice(stripped.indexOf('{') + 1, stripped.lastIndexOf('}'));
    const result = await new AsyncFunction('tools', 'ToolCallError', body)(tools, ToolCallError);
    if (result !== undefined) wire({type:'returned',value:snapshot(result)});
    // Give rejected, unawaited promises one event-loop turn to surface.
    await new Promise(resolve => setImmediate(resolve));
    if (!rejected) wire({type:'done'});
} catch (error) { wire({type:'failed',error:String(error?.stack ?? error)}); }
