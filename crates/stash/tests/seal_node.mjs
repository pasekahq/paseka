// Seals one secret with docs/stash/seal.mjs for the cross-language test of tests/node.rs.
// Usage: node seal_node.mjs SEAL_MJS TOKEN PUBLIC_KEY, the secret as JSON on stdin; the payload
// goes to stdout.
import { pathToFileURL } from 'node:url';

const [sealPath, token, publicKey] = process.argv.slice(2);
const { seal } = await import(pathToFileURL(sealPath).href);
let input = '';
for await (const chunk of process.stdin) input += chunk;
process.stdout.write(await seal({ v: '1', t: token, k: publicKey }, JSON.parse(input)));
