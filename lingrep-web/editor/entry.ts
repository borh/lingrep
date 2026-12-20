// Re-exports the CodeMirror modules that the lingrep patterns editor uses.
// Bundled by esbuild (see package.json "build") into a single vendored ESM asset.
export { EditorState, StateField } from "@codemirror/state";
export {
  EditorView,
  ViewPlugin,
  Decoration,
  keymap,
  lineNumbers,
  placeholder,
  hoverTooltip,
  showTooltip,
} from "@codemirror/view";
export {
  defaultKeymap,
  history,
  historyKeymap,
  indentWithTab,
} from "@codemirror/commands";
export { bracketMatching } from "@codemirror/language";
export {
  autocompletion,
  closeBrackets,
  closeBracketsKeymap,
  completionKeymap,
  snippetCompletion,
} from "@codemirror/autocomplete";
export {
  forceLinting,
  linter,
  lintGutter,
  lintKeymap,
  previousDiagnostic,
} from "@codemirror/lint";
export { highlightSelectionMatches, searchKeymap } from "@codemirror/search";
