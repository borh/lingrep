import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { SNAPSHOT_FIELDS, parseSnapshot } from './model.js';

const fixture = JSON.parse(readFileSync(new URL('./run-snapshot.json', import.meta.url), 'utf8'));

test('the snapshot that the server serializes holds exactly the fields that the page parses', () => {
  assert.deepEqual(Object.keys(fixture).sort(), [...SNAPSHOT_FIELDS, 'rows'].sort());
  assert.deepEqual(parseSnapshot(fixture), fixture);
});

test('a snapshot missing a field or carrying an unknown one fails to parse', () => {
  for (const field of SNAPSHOT_FIELDS) {
    const { [field]: _, ...missing } = fixture;
    assert.throws(() => parseSnapshot(missing), /saved result/, field);
  }
  assert.throws(() => parseSnapshot({ ...fixture, elapsed: 0 }), /elapsed/);
});

test('saved results validate the field and token values that the page uses', () => {
  const overflow = JSON.parse('1e400');
  assert.throws(() => parseSnapshot({...fixture, error: overflow}), /error/);
  assert.throws(() => parseSnapshot({...fixture, contract_run: overflow}), /contract_run/);
  const invalid = structuredClone(fixture);
  invalid.rows.copula[0].left_context[0].attributes.text = 42;
  assert.throws(() => parseSnapshot(invalid), /match records/);
});
