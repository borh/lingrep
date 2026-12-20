// The subset of the pinned editor bundles used by the browser. Both bundles
// load dynamically so plain text editing remains available if either fails.
type Point = {row: number; column: number};
export interface SyntaxNode {
  namedDescendantForIndex(index: number): SyntaxNode;
  text: string;
  type: string;
  startIndex: number;
  endIndex: number;
  startPosition: {row: number};
  endPosition: {row: number};
  parent: SyntaxNode | null;
  previousSibling: SyntaxNode | null;
  previousNamedSibling: SyntaxNode | null;
  lastNamedChild: SyntaxNode | null;
  namedChildren: SyntaxNode[];
  isError: boolean;
  hasError: boolean;
  childForFieldName(name: string): SyntaxNode | null;
}
export interface Tree {
  rootNode: SyntaxNode;
  getChangedRanges(next: Tree): {startIndex: number; endIndex: number}[];
  edit(change: {
    startIndex: number; oldEndIndex: number; newEndIndex: number;
    startPosition: Point; oldEndPosition: Point; newEndPosition: Point;
  }): void;
  delete(): void;
  walk(): {
    currentNode: SyntaxNode;
    nodeIsMissing: boolean;
    nodeType: string;
    gotoFirstChild(): boolean;
    gotoNextSibling(): boolean;
    gotoParent(): boolean;
  };
}
export type Capture = {name: string; node: SyntaxNode};
export interface TreeSitter {
  Parser: {
    init(options: {locateFile(name: string): string}): Promise<void>;
    new(): {setLanguage(language: object): void; parse(source: string, oldTree?: Tree | null): Tree | null};
  };
  Language: {load(url: string): Promise<object>};
  Query: new(language: object, source: string) => {captures(root: SyntaxNode): Capture[]};
}

type Change = {from: number; to: number; insert: string};
type Transaction = {
  changes?: Change | Change[];
  selection?: {anchor: number; head?: number};
  scrollIntoView?: boolean;
  userEvent?: string;
};
export interface EditorState {
  doc: {
    length: number;
    lineAt(pos: number): {number: number; from: number; text: string};
    sliceString(from: number, to: number): string;
  };
  selection: {main: {anchor: number; head: number}};
  replaceSelection(text: string): Transaction;
}
export interface View {
  state: EditorState;
  contentDOM: HTMLElement;
  scrollDOM: HTMLElement;
  lineBlockAt(pos: number): {top: number; bottom: number};
  dispatch(transaction: Transaction): void;
  focus(): void;
}
export type Update = {
  startState: EditorState;
  changes: {iterChangedRanges(f: (fromA: number, toA: number, fromB: number, toB: number) => void): void};
  view: View; state: EditorState; docChanged: boolean; selectionSet: boolean};
export type Lint = {from: number; to: number; severity: "warning" | "error"; message: string; source: string};
export type CompletionContext = {state: EditorState; pos: number; explicit: boolean};
type Tooltip = {pos: number; end?: number; above: boolean; create(): {dom: HTMLElement}};
type Command = (view: View) => boolean;
type Key = {key?: string; run?: Command; preventDefault?: boolean};
type Decorations = object;
export interface CodeMirror {
  EditorView: {
    new(config: {parent: HTMLElement; doc: string; extensions: object[]}): View;
    contentAttributes: {of(attributes: Record<string, string>): object};
    updateListener: {of(listener: (update: Update) => void): object};
    theme(styles: object): object;
    lineWrapping: object;
  };
  ViewPlugin: {
    fromClass<T>(plugin: new(view: View) => T, spec: {decorations(value: T): Decorations}): object;
  };
  Decoration: {none: Decorations; mark(style: {class: string}): {range(from: number, to: number): object};
    set(ranges: object[], sort?: boolean): Decorations};
  StateField: {
    define<T>(field: {
      create(state: EditorState): T;
      update(value: T, transaction: {docChanged: boolean; selection?: object; state: EditorState}): T;
      provide(field: object): object;
    }): object;
  };
  showTooltip: {from(field: object): object};
  hoverTooltip(source: (view: View, pos: number) => Tooltip | null): object;
  autocompletion(options: {override: ((context: CompletionContext) => {from: number; options: object[]} | null)[]}): object;
  snippetCompletion(template: string, completion: {label: string}): object;
  linter(source: (view: View) => Promise<Lint[]>, options: {delay: number; needsRefresh(): boolean}): object;
  forceLinting(view: View): void;
  previousDiagnostic: Command;
  keymap: {of(bindings: readonly Key[]): object};
  closeBracketsKeymap: readonly Key[];
  defaultKeymap: readonly Key[];
  historyKeymap: readonly Key[];
  completionKeymap: readonly Key[];
  lintKeymap: readonly Key[];
  searchKeymap: readonly Key[];
  history(): object;
  closeBrackets(): object;
  bracketMatching(): object;
  highlightSelectionMatches(): object;
  lineNumbers(): object;
  lintGutter(): object;
  placeholder(text: string): object;
}
