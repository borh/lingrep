interface HTMLElementEventMap {
  "sample:source": CustomEvent<{ranges: [number, number][]} | {definition: string}>;
  "pattern:valid": CustomEvent<{source: string; reason?: string; stats?: {definitions: number} | null; tokenKeys?: string[] | null}>;
}
interface DocumentEventMap {
  "pattern:cursor": CustomEvent<{offset: number | null}>;
  "pattern:invalid": CustomEvent<{from: number | null}>;
  "sample:rendered": CustomEvent<{pattern: string}>;
  "pattern:valid": HTMLElementEventMap["pattern:valid"];
  "pattern:check-examples": CustomEvent<{name: string}>;
}
