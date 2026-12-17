import { currentLocale, t } from "../i18n.js";

type Width = { min: number; max: number | null };
type Binding = {name: string} & (
  | ({kind: "token" | "span"} & Width)
  | {kind: "node" | "edge" | "count" | "measure"}
);
type DraftBinding = Binding | {name: string; kind?: undefined};
export type Inspection = Width & {name: string; bindings: Binding[]; attributes: string[]};
type Definition = {name: string; kind: string; parameter?: string};
type Header = Definition & {from: number};
export interface CheckedSource {
  source: string;
  inspections?: Inspection[];
  headers?: Header[];
}
type LabelNames = Record<string, Record<string, Record<string, {en: string; ja?: string; unidic?: string}>>>;
type Signature = {name: string; params: {label: string; doc: string}[]; doc: string};

interface CompletionEnvironment {
  definitions: Definition[];
  captures: string[];
  symbols?: Definition[];
  captureInfo?: Map<string, string | undefined>;
  countHead?: string | null;
  tokenKeys?: string[] | null;
  locale?: string;
}
type Option = {label: string; type: string; info?: string; template?: string; apply?: string; detail?: string};
type Endpoint = {
  kind: "endpoint" | "where";
  head?: string;
  compact?: boolean;
  incoming?: boolean;
  counted?: boolean;
  enhanced?: boolean;
  path?: boolean;
  regular?: boolean;
  negative?: boolean;
  binding?: boolean;
  dollar?: boolean;
};
type Completion =
  | Endpoint
  | {kind: "relation"; word: string; family?: boolean; regular?: boolean; modifiers?: boolean;
      inverse?: boolean; allowPath?: boolean; alternative?: boolean}
  | {kind: "attribute"; node?: boolean}
  | {kind: "next-word-arg"; first?: string; dollar: boolean}
  | {kind: "node-kind"; enhanced: boolean}
  | {kind: "reference"; kinds: string[]; policyOperand: boolean}
  | {kind: "metadata-key"; block: string}
  | {kind: "capture" | "key-capture-segment" | "key-capture-attribute" | "key-match-attribute"
      | "none" | "bundle" | "group" | "negative-assertion" | "pos-value" | "rel-value"
      | "by-value" | "same-as-arg" | "top-level" | "relation-set"};
type Cursor = Completion & {from: number; word: string};

export function symbolKey(name: string, kind: string) {
  return kind === "bundle" || kind === "group" ? `${kind}:${name}` : name;
}

export const PATTERN_ATTRIBUTES = [
  ["text", "Text with variant spellings folded"],
  ["surface", "Exact source text"],
  ["lemma", "Dictionary lemma"],
  ["norm", "Normalized form"],
  ["upos", "Portable coarse POS tag (VERB, NOUN, …)"],
  ["xpos", "Provider-native POS tag"],
  ["unidic.pos1", "UniDic POS level 1 (major category)"],
  ["unidic.pos2", "UniDic POS level 2"],
  ["unidic.pos3", "UniDic POS level 3"],
  ["unidic.pos4", "UniDic POS level 4"],
  ["unidic.ctype", "UniDic conjugation type (カ行変格, 五段-カ行, …)"],
  ["unidic.cform", "UniDic conjugation form (終止形-一般, 連用形-一般, …)"],
  ["unidic.lform", "UniDic lexeme reading"],
  ["unidic.pron", "UniDic pronunciation"],
  ["unidic.orthbase", "UniDic base written form"],
  ["unidic.pronbase", "UniDic base pronunciation"],
  ["unidic.goshu", "UniDic word origin class (和, 漢, 外, …)"],
  ["unidic.itype", "UniDic initial variation type"],
  ["unidic.iform", "UniDic initial variation form"],
  ["unidic.ftype", "UniDic final variation type"],
  ["unidic.fform", "UniDic final variation form"],
  ["unidic.icontype", "UniDic initial connection type"],
  ["unidic.fcontype", "UniDic final connection type"],
  ["unidic.type", "UniDic lexeme class"],
  ["unidic.lemmaid", "UniDic lemma ID"],
  ["unidic.kana", "UniDic reading in kana"],
  ["unidic.kanabase", "UniDic base reading in kana"],
  ["unidic.form", "UniDic word form"],
  ["unidic.formbase", "UniDic base word form"],
  ["unidic.atype", "UniDic accent type"],
  ["unidic.acontype", "UniDic accent connection type"],
  ["unidic.amodtype", "UniDic accent modification type"],
  ["unidic.lextype", "UniDic dictionary source"],
];

const NODE_ATTRIBUTES = [
  ["node.kind", "Word or enhanced empty node"],
  ["node.id", "Sentence-local CoNLL-U ID"],
];

const SCHEMA_ATTRIBUTES: Record<string, string> = {
  "dep.head": "Number of the word this one attaches to (0 at the root)",
  "dep.rel": "Dependency relation to the head",
  "dep.enhanced": "Enhanced dependencies",
  "conllu.feats": "CoNLL-U FEATS column as written",
  "conllu.misc": "CoNLL-U MISC column as written",
};
/** The attributes to complete, as `[name, description]`: the bound corpus's `tokenKeys` when the page names them, known ones first, else every attribute the list above describes. */
export function patternAttributes(tokenKeys: string[] | null | undefined) {
  if (!tokenKeys?.length) return PATTERN_ATTRIBUTES;
  const known = PATTERN_ATTRIBUTES.filter(([name]) => tokenKeys.includes(name));
  const others = tokenKeys
    .filter((key) => !known.some(([name]) => name === key))
    .map((key) => [key, SCHEMA_ATTRIBUTES[key] ?? (key.startsWith("feat.") ? `UD feature ${key.slice(5)}` : "Attribute of this corpus")]);
  return [...known, ...others];
}

const HELP_JA: Record<string, string> = {
  "Text with variant spellings folded": "テキスト（表記をそろえた形）",
  "Exact source text": "表層形（原文のとおり）",
  "Dictionary lemma": "辞書形（見出し語）",
  "Normalized form": "正規化形",
  "Portable coarse POS tag (VERB, NOUN, …)": "共通の品詞タグ（VERB, NOUN, …）",
  "Provider-native POS tag": "解析器固有の品詞タグ",
  "UniDic POS level 1 (major category)": "UniDic 品詞大分類",
  "UniDic POS level 2": "UniDic 品詞中分類",
  "UniDic POS level 3": "UniDic 品詞小分類",
  "UniDic POS level 4": "UniDic 品詞細分類",
  "UniDic conjugation type (カ行変格, 五段-カ行, …)": "UniDic 活用型（カ行変格、五段-カ行など）",
  "UniDic conjugation form (終止形-一般, 連用形-一般, …)": "UniDic 活用形（終止形-一般、連用形-一般など）",
  "UniDic lexeme reading": "UniDic 語彙素読み",
  "UniDic pronunciation": "UniDic 発音形出現形",
  "UniDic base written form": "UniDic 書字形基本形",
  "UniDic base pronunciation": "UniDic 発音形基本形",
  "UniDic word origin class (和, 漢, 外, …)": "UniDic 語種（和、漢、外など）",
  "UniDic initial variation type": "UniDic 語頭変化型",
  "UniDic initial variation form": "UniDic 語頭変化形",
  "UniDic final variation type": "UniDic 語末変化型",
  "UniDic final variation form": "UniDic 語末変化形",
  "UniDic initial connection type": "UniDic 語頭変化結合型",
  "UniDic final connection type": "UniDic 語末変化結合型",
  "UniDic lexeme class": "UniDic 語彙素類",
  "UniDic lemma ID": "UniDic 語彙素ID",
  "UniDic reading in kana": "UniDic 仮名形出現形",
  "UniDic base reading in kana": "UniDic 仮名形基本形",
  "UniDic word form": "UniDic 語形出現形",
  "UniDic base word form": "UniDic 語形基本形",
  "UniDic accent type": "UniDic アクセント型",
  "UniDic accent connection type": "UniDic アクセント結合型",
  "UniDic accent modification type": "UniDic アクセント修飾型",
  "UniDic dictionary source": "UniDic 辞書種別",
  "Number of the word this one attaches to (0 at the root)": "係り先の語番号（文の中心は 0）",
  "Dependency relation to the head": "係り先との関係",
  "Enhanced dependencies": "拡張係り受け",
  "CoNLL-U FEATS column as written": "CoNLL-U の FEATS 欄そのまま",
  "CoNLL-U MISC column as written": "CoNLL-U の MISC 欄そのまま",
  "Attribute of this corpus": "このコーパスの属性",
  "Read the first token of a capture span": "キャプチャ範囲の最初のトークンの値",
  "Read the last token of a capture span": "キャプチャ範囲の最後のトークンの値",
  "Concatenate the attribute across the complete capture span": "キャプチャ範囲全体の値をつなげる",
  "Declared role (e.g. helper, research)": "定義の役割（helper, research など）",
  "Research category for the declaration": "定義の研究上の分類",
  "Provenance of the declaration": "定義の出典",
  "Example sentences, as a JSON-style list": "例文（JSON 形式のリスト）",
  "Sentences the declaration must NOT match": "一致してはならない文",
  "Analysis layer (e.g. S0, S1, S2, S3)": "分析の層（S0, S1, S2, S3 など）",
  "Pattern type (e.g. 文末尾から)": "パターンの種類（文末尾から など）",
  "命題: the propositional form covered": "命題: 対象とする命題の形",
  "Authoring status (TODO, FIXME, …)": "作成の状況（TODO, FIXME, …）",
  "How this maps to its upstream source": "元の資料との対応",
  "Compiler-owned: published name for this definition": "コンパイラが扱うキー: この定義の公開名",
  "Compiler-owned: %group membership, as a list": "コンパイラが扱うキー: 所属する %group のリスト",
  "Compiler-owned: rank used by `resolve … priority_order`": "コンパイラが扱うキー: `resolve … priority_order` の順位",
  "Compiler-owned: publication key": "コンパイラが扱うキー: 集計のキー",
  "Compiler-owned: published-value transform": "コンパイラが扱うキー: 公開する値の変換",
  "Compiler-owned: publication tags": "コンパイラが扱うキー: 公開のタグ",
  "Compiler-owned: rendering selector": "コンパイラが扱うキー: 表示の指定",
  "Compiler-owned: dictionary the catalog expects": "コンパイラが扱うキー: カタログが想定する辞書",
  "Compiler-owned: anchor an `admit` measures against": "コンパイラが扱うキー: `admit` が基準にする位置",
  "Compiler-owned: nesting ceiling for this catalog": "コンパイラが扱うキー: カタログの入れ子の上限",
  "Emitting pattern declaration": "一致を出力するパターンの定義",
  "Reusable definition; emits no matches": "再利用する部品の定義（一致は出力しない）",
  "Inline authored-term inventory": "語の一覧（レキシコン）の定義",
  "Named value list for `in` / `not in`": "`in` / `not in` で使う値の一覧",
  "File-level metadata values; precedes every declaration": "ファイル全体のメタデータの既定値（どの定義よりも前に書く）",
  "Closes the catalog's descriptive key set": "カタログで使う説明キーを宣言して閉じる",
  "Ordered publication program; one per catalog": "公開の手順（カタログに一つ）",
  "Zero-width: expression ends here": "直前にあることを確かめる（幅ゼロ）",
  "Zero-width: expression starts here": "直後に続くことを確かめる（幅ゼロ）",
  "Zero-width negated lookbehind": "直前にないことを確かめる（幅ゼロ）",
  "Zero-width negated lookahead": "直後に続かないことを確かめる（幅ゼロ）",
  "Repeat a captured span, compared by a canonical schema key": "キャプチャした範囲の繰り返し（スキーマのキーで比べる）",
  "Name a token condition for use as [@name].": "トークンの条件に名前を付け、[@名前] で参照します。",
  "Select definitions by metadata and refer to them as %name in a policy.": "メタデータで定義を選び、policy で %名前 として参照します。",
  "Reusable metadata for a definition": "定義に適用するメタデータのまとまり",
  "Apply a previously declared bundle to the next definition.": "宣言済みの bundle を次の定義に適用します。",
  "Replace a bundle value or remove it with none.": "bundle の値を上書きします。none で削除します。",
  "Match single-token captures in any order, allowing gaps.": "1 語ずつのキャプチャを任意の順で探します。間に別の語があっても一致します。",
  "Ignore tokens matching @test while matching this pattern.": "このパターンの照合中は @テスト に一致する語を読み飛ばします。",
  "Match values by cosine similarity to a word vector.": "単語ベクトルのコサイン類似度で値を照合します。",
  "Keep matches that satisfy the listed constraints.": "指定した条件をすべて満たす一致だけを残します。",
  "Calculate values for each match and name them with as $name.": "一致ごとに値を計算し、as $名前 で名前を付けます。",
  "test (token condition)": "テスト（トークンの条件）",
  "group (policy subject)": "グループ（公開規則の対象）",
  "bundle (shared metadata)": "バンドル（共通のメタデータ）",
  "Choose which values to use for grouping matches.": "一致を集計するための値を指定します。",
  "Name the analyzer and resource for this catalog.": "カタログで想定する解析器とリソースを指定します。",
  "Identify a word vector file by resource name and BLAKE3 digest.": "単語ベクトルファイルのリソース名と BLAKE3 ダイジェストを指定します。",
  "Declare the expected labels for attributes such as upos and dep.rel.": "upos や dep.rel などの属性で想定するラベルを宣言します。",
  "Assign a role and labels to a capture on each reading.": "解釈ごとにキャプチャの役割とラベルを指定します。",
  "Collect distinct label values by role for each reading.": "解釈ごとに役割別のラベル値を重複なく集めます。",
  "Select among overlapping matches by rank.": "重なる一致から順位に従って選びます。",
  "Drop a match if the specified relation holds.": "指定した関係が成り立つ一致を除きます。",
  "Keep a match only if the specified relation holds.": "指定した関係が成り立つ一致だけを残します。",
  "Remove matching material at the start or end of a match.": "一致の先頭または末尾から条件に合う部分を取り除きます。",
  "Keep matches that pass the publication conditions.": "公開条件を満たす一致だけを残します。",
  "Capture one token as $name.": "1 トークンを $name としてキャプチャします。",
  "The second word must immediately follow the first. Punctuation and skipped words count.": "2 番目の語が最初の語の直後にあること。句読点や読み飛ばした語も数えます。",
  "The first word.": "最初の語。",
  "The next word.": "直後の語。",
  "Named capture group": "名前付きキャプチャ",
  "Emitting pattern declaration: pattern NAME := expression.": "一致を出力するパターンの定義: pattern 名前 := 式.",
  "Reusable definition; reference it with @NAME. Emits no matches of its own.": "再利用する部品の定義。@名前 で参照します。それ自体は一致を出力しません。",
  "Authored-term inventory; use matches or summarize to inspect occurrences.": "語の一覧（レキシコン）。出現は matches か summarize で確かめます。",
  "Names a value list: set NAME := {a, b}. Reference it as [attr in @NAME].": "値の一覧に名前を付けます: set 名前 := {a, b}. [属性 in @名前] で参照します。",
  "File-level metadata values. Precedes the first annotation or declaration.": "ファイル全体のメタデータの既定値。最初の注記や定義より前に書きます。",
  "Declares — and closes — the catalog's descriptive key set.": "カタログで使う説明キーを宣言し、それ以外を使えなくします。",
  "Ordered publication program. Order is semantic.": "公開の手順。書いた順に意味があります。",
  "Closes a `defaults`, `schema`, `bundle`, or `policy` block.": "`defaults`、`schema`、`bundle`、`policy` のブロックを閉じます。",
  "Membership test: [text in {ある, 有る}]. Negate with `not in`.": "値の一覧に含まれるか: [text in {ある, 有る}]。否定は `not in`。",
  "Repeats a captured span: same_as($name, by=text). The projection is any canonical schema key.": "キャプチャした範囲を繰り返します: same_as($名前, by=text)。比べる属性はスキーマの任意のキーです。",
  "Zero-width lookbehind: the expression must end at this boundary without consuming input.": "後読み（幅ゼロ）: 式がこの位置で終わること。トークンは消費しません。",
  "Zero-width lookahead: the expression must start at this boundary without consuming input.": "先読み（幅ゼロ）: 式がこの位置から始まること。トークンは消費しません。",
  "Negated zero-width lookbehind: the expression must NOT end here.": "否定の後読み（幅ゼロ）: 式がここで終わらないこと。",
  "Negated zero-width lookahead: the expression must NOT start here.": "否定の先読み（幅ゼロ）: 式がここから始まらないこと。",
  "Compare surface forms after folding spelling variants.": "表記ゆれをまとめてから表層形を比べます。",
  "Compare the exact source text.": "原文の表記のまま比べます。",
  "Compare dictionary lemmas (inflection-insensitive).": "辞書形を比べます（活用の違いを無視）。",
  "Compare normalized forms.": "正規化形を比べます。",
  "Compare portable coarse POS tags.": "共通の品詞タグを比べます。",
  "Compare provider-native POS tags.": "解析器固有の品詞タグを比べます。",
  "Compare UniDic kana readings.": "UniDic の仮名の読みを比べます。",
  "Compare UniDic pronunciations.": "UniDic の発音を比べます。",
  "same_as comparison attribute": "same_as で比べる属性",
  "same_as comparison projection: any canonical schema key.": "same_as で比べる属性。スキーマの任意のキーを使えます。",
  "named capture": "名前付きキャプチャ",
  "captured span to repeat": "繰り返すキャプチャ範囲",
  "named capture, defined by name:[] or (?<name> …)": "名前付きキャプチャ（name:[] または (?<name> …) で定義）",
  "no capture with this name in this definition": "この定義にその名前のキャプチャはありません",
  "Find a head with a matching dependent": "条件に合う従属語を持つ主辞を検索",
  "Find a dependent with a matching head": "条件に合う主辞を持つ従属語を検索",
  "Any dependency label": "任意の依存関係ラベル",
  "Search enhanced dependencies": "拡張依存関係を検索",
  "Follow one or more edges": "1 本以上の辺をたどる",
  "Follow steps in order. Use ^ to go to a head and [test] to check the current node.": "順に辺をたどります。^ で主辞に移動し、[test] で現在のノードを調べます。",
  "Follow this step zero or more times": "この辺を 0 回以上たどります",
  "Follow this step one or more times": "この辺を 1 回以上たどります",
  "Follow this step at most once": "この辺を 0 回または 1 回たどります",
  "Follow an edge to its head": "辺を逆にたどって主辞に移動します",
  "Word or enhanced empty node": "語または拡張依存関係の空ノード",
  "Sentence-local CoNLL-U ID": "文内の CoNLL-U ID",
  "Return once per head with a matching dependent": "条件に合う従属語があれば主辞ごとに 1 件を返します",
  "Return the dependent and bind its head as $head": "従属語を返し、主辞を $head に束縛します",
  "Require no matching dependent": "条件に合う従属語がない場合に一致します",
  "Match a label and its subtypes on one edge": "1 本の辺で指定したラベルとその下位分類に一致します",
  "Match a relation with this deep feature": "この深層素性を持つ依存関係に一致します",
  "Match a relation without this deep feature": "この深層素性を持たない依存関係に一致します",
  "The left word must precede the right word. Other words may intervene.": "左の語が右の語より前にあれば、間に別の語があっても一致します。",
  "The left token of the focused search": "検索対象となる左側の語",
  "The head of the focused token": "検索対象の語の主辞",
  "Bind a word and return one match per assignment": "語を束縛し、割り当てごとに 1 件を返します",
  "Count matching dependents, including zero": "該当する従属語の数を 0 件も含めて記録します",
  "Bind the enhanced edge and its label": "拡張依存関係の辺とラベルを束縛します",
  "Measurement for this match": "この一致の測定値",
  "Use a captured token’s basic head": "キャプチャした語の基本依存関係の主辞を使います",
  "no such definition in this document": "この文書にその定義はありません",
  "fragment (reusable; emits no matches)": "部品（再利用する定義。一致は出力しない）",
  "fragment (emits nothing)": "部品（一致を出力しない）",
  "lexicon (authored-term inventory; emits occurrences)": "レキシコン（語の一覧。出現を出力する）",
  "lexicon": "レキシコン",
  "set (named values; emits no matches)": "値の一覧（一致は出力しない）",
  "set (named values)": "値の一覧",
  "pattern (emits matches)": "パターン（一致を出力する）",
  "pattern": "パターン",
};
export const help = (text: string, locale: string) => (locale === "ja" ? HELP_JA[text] ?? text.replace(/^UD feature (.+)$/, "UD の素性 $1") : text);

let valueNames: LabelNames | null = null;
/** Sets the value names completions and hovers read: the `sets` object of label-names.json. */
export function setValueNames(sets: LabelNames) {
  valueNames = sets;
}
const VALUE_SETS: Record<string, string[]> = { upos: ["ud-v2", "spacy"], "dep.rel": ["ud-v2", "clearnlp"] };
const capitalized = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);
/** The values of `attribute` the label sets name, as `[value, description]`: the name in `locale` (English where a value has no Japanese name), with the UniDic categories a upos tag covers, and the label set for a value only ClearNLP has. */
export function attributeValueNames(attribute: string, locale = "en") {
  const sets = VALUE_SETS[attribute] ?? (attribute.startsWith("unidic.") ? ["unidic"] : []);
  const seen = new Map<string, string>();
  for (const set of sets) {
    for (const [value, name] of Object.entries(valueNames?.[set]?.[attribute] ?? {})) {
      if (seen.has(value)) continue;
      const ja = locale === "ja" && name.ja;
      const unidic = name.unidic && name.unidic !== (ja ? name.ja : name.en) ? (ja ? `（${name.unidic}）` : ` (${name.unidic})`) : "";
      const described = (ja || capitalized(name.en)) + unidic + (set === "clearnlp" ? " · ClearNLP" : "");
      seen.set(value, described);
    }
  }
  return [...seen].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
}

export const PATTERN_BY_VALUES = PATTERN_ATTRIBUTES.map(([name]) => name);
export const PATTERN_KEY_COMPONENTS = [
  ["first", "Read the first token of a capture span"],
  ["last", "Read the last token of a capture span"],
  ["span", "Concatenate the attribute across the complete capture span"],
];

// Descriptive keys a catalog declares, and the compiler-owned keys that are
// admitted without declaration. Counts are occurrences across the tracked
// catalogs, which is why `role` and `source` lead: the list was previously
// missing the four most-used keys entirely.
//
// A `schema` block CLOSES a catalog's descriptive key set, so this list is a
// starting point rather than a guarantee — an undeclared key is refused, and
// a compiler-owned key is an error to declare.
const DESCRIPTIVE_METADATA_KEYS = [
  ["role", "Declared role (e.g. helper, research)"],
  ["category", "Research category for the declaration"],
  ["source", "Provenance of the declaration"],
  ["examples", "Example sentences, as a JSON-style list"],
  ["counterexamples", "Sentences the declaration must NOT match"],
  ["layer", "Analysis layer (e.g. S0, S1, S2, S3)"],
  ["type", "Pattern type (e.g. 文末尾から)"],
  ["meidai", "命題: the propositional form covered"],
  ["status", "Authoring status (TODO, FIXME, …)"],
  ["mapping_note", "How this maps to its upstream source"],
];
export const PATTERN_METADATA_KEYS = [
  ...DESCRIPTIVE_METADATA_KEYS,
  // Compiler-owned: admitted without declaration, and an error to declare.
  ["output_name", "Compiler-owned: published name for this definition"],
  ["groups", "Compiler-owned: %group membership, as a list"],
  ["priority_order", "Compiler-owned: rank used by `resolve … priority_order`"],
  ["key", "Compiler-owned: publication key"],
  ["transform", "Compiler-owned: published-value transform"],
  ["tags", "Compiler-owned: publication tags"],
  ["render", "Compiler-owned: rendering selector"],
  ["dictionary", "Compiler-owned: dictionary the catalog expects"],
  ["anchor", "Compiler-owned: anchor an `admit` measures against"],
  ["max_nesting", "Compiler-owned: nesting ceiling for this catalog"],
];

export const PATTERN_TOP_LEVEL = [
  { label: "pattern", template: "pattern ${name} := ${}.", type: "keyword", info: "Emitting pattern declaration" },
  { label: "fragment", template: "fragment ${name} := ${}.", type: "keyword", info: "Reusable definition; emits no matches" },
  { label: "lexicon", template: "lexicon ${name} by [text, norm] := {\n  \"${term}\"\n}.", type: "keyword", info: "Inline authored-term inventory" },
  { label: "set", template: "set ${NAME} := {${}}.", type: "keyword", info: "Named value list for `in` / `not in`" },
  { label: "test", template: "test ${name} := ${upos}=${NOUN}.", type: "keyword", info: "Name a token condition for use as [@name]." },
  { label: "group", template: "group ${name} := ${layer} = \"${S1}\".", type: "keyword", info: "Select definitions by metadata and refer to them as %name in a policy." },
  { label: "use", template: "use @${name}", type: "keyword", info: "Apply a previously declared bundle to the next definition." },
  { label: "defaults", template: "defaults\n  ${}\nend", type: "keyword", info: "File-level metadata values; precedes every declaration" },
  { label: "schema", template: "schema\n  ${}\nend", type: "keyword", info: "Closes the catalog's descriptive key set" },
  { label: "bundle", template: "bundle ${name}\n  ${}\nend", type: "keyword", info: "Reusable metadata for a definition" },
  { label: "policy", template: "policy\n  ${}\nend", type: "keyword", info: "Ordered publication program; one per catalog" },
  { label: "any_order", template: "any_order(${a}:[], ${b}:[])", type: "function", info: "Match single-token captures in any order, allowing gaps." },
  { label: "preceded_by", template: "preceded_by(${})", type: "function", info: "Zero-width: expression ends here" },
  { label: "followed_by", template: "followed_by(${})", type: "function", info: "Zero-width: expression starts here" },
  { label: "!preceded_by", template: "!preceded_by(${[]})", type: "function", info: "Zero-width negated lookbehind" },
  { label: "!followed_by", template: "!followed_by(${[]})", type: "function", info: "Zero-width negated lookahead" },
  { label: "same_as", template: "same_as($${name}, by=${text})", type: "function", info: "Repeat a captured span, compared by a canonical schema key" },
  { label: "capture", detail: "name:[]", template: "${name}:[${}]", type: "function", info: "Capture one token as $name." },
  { label: "capture span", detail: "(?<name> …)", template: "(?<${name}> ${})", type: "function", info: "Named capture group" },
  { label: "dependency", detail: "[] -[obj]-> _", template: "[upos=${VERB}] -[${obj}]-> ${_}", type: "function", info: "Find a head with a matching dependent" },
  { label: "dependency (incoming)", detail: "[] <-[obj]- []", template: "[upos=${NOUN}] <-[${obj}]- [upos=${VERB}]", type: "function", info: "Find a dependent with a matching head" },
];

// Documentation shown on hover. Keyword entries double as operator docs.
const NEXT_WORD_HELP = "The second word must immediately follow the first. Punctuation and skipped words count.";
const PATH_HELP = "Follow steps in order. Use ^ to go to a head and [test] to check the current node.";

export const PATTERN_KEYWORD_DOCS = [
  ["next_word", NEXT_WORD_HELP],
  ["pattern", "Emitting pattern declaration: pattern NAME := expression."],
  ["fragment", "Reusable definition; reference it with @NAME. Emits no matches of its own."],
  ["lexicon", "Authored-term inventory; use matches or summarize to inspect occurrences."],
  ["set", "Names a value list: set NAME := {a, b}. Reference it as [attr in @NAME]."],
  ["test", "Name a token condition for use as [@name]."],
  ["group", "Select definitions by metadata and refer to them as %name in a policy."],
  ["bundle", "Reusable metadata for a definition"],
  ["use", "Apply a previously declared bundle to the next definition."],
  ["override", "Replace a bundle value or remove it with none."],
  ["any_order", "Match single-token captures in any order, allowing gaps."],
  ["skip", "Ignore tokens matching @test while matching this pattern."],
  ["near", "Match values by cosine similarity to a word vector."],
  ["where", "Keep matches that satisfy the listed constraints."],
  ["measure", "Calculate values for each match and name them with as $name."],
  ["defaults", "File-level metadata values. Precedes the first annotation or declaration."],
  ["schema", "Declares — and closes — the catalog's descriptive key set."],
  ["policy", "Ordered publication program. Order is semantic."],
  ["key", "Choose which values to use for grouping matches."],
  ["analyzer", "Name the analyzer and resource for this catalog."],
  ["vectors", "Identify a word vector file by resource name and BLAKE3 digest."],
  ["labels", "Declare the expected labels for attributes such as upos and dep.rel."],
  ["interpret", "Assign a role and labels to a capture on each reading."],
  ["classify", "Collect distinct label values by role for each reading."],
  ["resolve", "Select among overlapping matches by rank."],
  ["exclude", "Drop a match if the specified relation holds."],
  ["require", "Keep a match only if the specified relation holds."],
  ["detach", "Remove matching material at the start or end of a match."],
  ["admit", "Keep matches that pass the publication conditions."],
  ["end", "Closes a `defaults`, `schema`, `bundle`, or `policy` block."],
  ["in", "Membership test: [text in {ある, 有る}]. Negate with `not in`."],
  ["same_as", "Repeats a captured span: same_as($name, by=text). The projection is any canonical schema key."],
  ["preceded_by", "Zero-width lookbehind: the expression must end at this boundary without consuming input."],
  ["followed_by", "Zero-width lookahead: the expression must start at this boundary without consuming input."],
  ["not_preceded_by", "Negated zero-width lookbehind: the expression must NOT end here."],
  ["not_followed_by", "Negated zero-width lookahead: the expression must NOT start here."],
];

export const PATTERN_ATTRIBUTE_EXAMPLES: Record<string, string> = {
  text: "[text=走った]",
  lemma: "[lemma=走る]",
  upos: "[upos=VERB]",
  "unidic.pos1": "[unidic.pos1=動詞]",
  "unidic.ctype": "[unidic.ctype=五段-カ行]",
  "unidic.cform": "[unidic.cform=終止形]",
  "unidic.goshu": "[unidic.goshu=和]",
  "unidic.kana": "[unidic.kana=ハシ]",
  "unidic.pron": "[unidic.pron=はし]",
  "unidic.atype": "[unidic.atype=3]",
  "unidic.lemmaid": "[unidic.lemmaid=28806]",
};

export const PATTERN_BY_VALUE_DOCS: Record<string, string> = {
  text: "Compare surface forms after folding spelling variants.",
  surface: "Compare the exact source text.",
  lemma: "Compare dictionary lemmas (inflection-insensitive).",
  norm: "Compare normalized forms.",
  upos: "Compare portable coarse POS tags.",
  xpos: "Compare provider-native POS tags.",
  "unidic.kana": "Compare UniDic kana readings.",
  "unidic.pron": "Compare UniDic pronunciations.",
};

// Signature help for calls that take arguments. `params` render in order with
// the active one emphasized; `doc` explains the call itself.
export const PATTERN_SIGNATURES: Record<string, Signature> = {
  next_word: {
    name: "next_word",
    params: [
      { label: "$first", doc: "The first word." },
      { label: "$next", doc: "The next word." },
    ],
    doc: NEXT_WORD_HELP,
  },
  same_as: {
    name: "same_as",
    params: [
      { label: "$capture", doc: "Named capture whose span is repeated." },
      { label: "by=text", doc: "Comparison projection: any canonical schema key." },
    ],
    doc: "Consumes the next span when it compares equal to the captured span.",
  },
};

const WORD_CHAR = /[\p{L}\p{N}_]/u;

export function* declarationHeaders(source: string) {
  const header = /(?:^[ \t]*|(?<=\.)[ \t]+)(?:bundle\s+([\p{L}\p{N}_]+)|(?:(pattern|fragment|test|set|lexicon|group)\s+)?([\p{L}\p{N}_]+)(?:\s*\(\s*([\p{L}\p{N}_]+)\s*\)|\s+by\s+\[[^\]]+\])?\s*:=)/gmu;
  for (const match of maskLiterals(source).matchAll(header)) {
    const [, bundle, kind, name, parameter] = match;
    yield { name: bundle ?? name, kind: bundle ? "bundle" : kind ?? "pattern", parameter, from: match.index };
  }
}

export function patternDefinitions(source: string, { includeDuplicates = false } = {}): Definition[] {
  const definitions = [];
  const seen = new Set<string>();
  for (const { name, kind, parameter } of declarationHeaders(source)) {
    const key = symbolKey(name, kind);
    if (!includeDuplicates && seen.has(key)) continue;
    seen.add(key);
    definitions.push(parameter ? { name, kind, parameter } : { name, kind });
  }
  return definitions;
}

export function definitionAtOffset(source: string, offset: number) {
  return definitionInHeaders(declarationHeaders(source), offset);
}

function definitionInHeaders(headers: Iterable<Header>, offset: number) {
  let found = null;
  for (const declaration of headers) {
    if (declaration.from > offset && found !== null) break;
    found = declaration;
  }
  return found && ["pattern", "fragment"].includes(found.kind) ? found.name : null;
}

export function patternPreview(source: string, label = "Pattern") {
  // Raw occurrences feed the pick: a name defined both as a fragment and as a
  // pattern picks its pattern site even though the navigation index dedupes
  // it away. The (+N more) count stays the distinct definition count.
  const occurrences = patternDefinitions(source, { includeDuplicates: true });
  if (occurrences.length === 0) return label;
  const picked =
    occurrences.find((definition) => definition.kind === "pattern") ??
    occurrences[0];
  const more = patternDefinitions(source).length - 1;
  return `${label}: ${picked.name}${more > 0 ? ` (+${more} more)` : ""}`;
}

function localDefinition(code: string, pos: number) {
  let start = 0;
  let assigned = false;
  let inPath = false;
  for (const stop of code.matchAll(/-\[\s*(?:enhanced\s+)?path\(|\]->|\.(?=\s|$)|:=/g)) {
    if (stop[0].startsWith("-[")) { inPath = true; continue; }
    if (stop[0] === "]->") { inPath = false; continue; }
    if (inPath && stop[0] === ".") continue;
    if (stop[0] === ":=") {
      inPath = false;
      if (assigned && stop.index >= pos) return code.slice(start, stop.index);
      if (assigned) start = stop.index;
      assigned = true;
    } else {
      if (stop.index >= pos) return code.slice(start, stop.index);
      start = stop.index + 1;
      assigned = false;
    }
  }
  return code.slice(start);
}

function maskLiterals(source: string) {
  return source.replace(/#[^\n]*|\/(?:\\.|[^/\\])*\/|"(?:\\.|[^"\\])*"/g, text => " ".repeat(text.length));
}

// Expand only masked declaration bodies for draft analysis. Metadata such as
// key: [...] precedes := and must never supply a binding.
function bindingBody(local: string) {
  const assignment = local.indexOf(":=");
  const body = assignment < 0 ? local : local.slice(assignment + 2);
  return body.replace(/(?<![\p{L}\p{N}_])([\p{L}\p{N}_]+)\s*:\s*(\[[^\]]*(?:\]|$))/gu, "(?<$1> $2)");
}

function captureBindings(source: string, pos: number | undefined, includeValues: boolean) {
  const code = maskLiterals(source);
  return scopedBindings(code, bindingBody(pos === undefined ? code : localDefinition(code, pos)), includeValues);
}

function scopedBindings(code: string, local: string, includeValues: boolean) {
  const names = new Map<string, string>();
  const addCaptures = (body: string, prefix: string) => {
    for (const [, name] of body.matchAll(/\(\?<\s*([\p{L}\p{N}_]+)\s*>/gu)) {
      names.set(prefix + name, "named capture, defined by name:[] or (?<name> …)");
    }
  };
  addCaptures(local, "");
  const inclusions = [...local.matchAll(/@([\p{L}\p{N}_]+)::([\p{L}\p{N}_]+)/gu)];
  if (inclusions.length) {
    const starts = new Map<string, number>();
    for (const declaration of code.matchAll(/(?:^|\s)([\p{L}\p{N}_]+)\s*:=/gu)) {
      starts.set(declaration[1], declaration.index + declaration[0].length);
    }
    for (const [, fragment, instance] of inclusions) {
      if (starts.has(fragment)) addCaptures(bindingBody(localDefinition(code, starts.get(fragment)!)), instance + "::");
    }
  }
  const compact = local.match(/\]\s*(\))?\s*(<)?-\[[^\]]+\]->?\s*(?:([\[_])|\(\?<)/u);
  if (compact) {
    const [, named, incoming, anonymous] = compact;
    if (!named) names.set("focus", "The left token of the focused search");
    if (incoming && anonymous) names.set("head", "The head of the focused token");
  }
  if (includeValues) {
    for (const binding of local.matchAll(/\bas\s+\$([\p{L}\p{N}_]+)\s*(\]->)?/gu)) {
      names.set(binding[1], binding[2] ? "Bind the enhanced edge and its label"
        : /\bmeasure\s/.test(local.slice(0, binding.index)) ? "Measurement for this match"
        : "Count matching dependents, including zero");
    }
  }
  return names;
}

export function patternCaptures(source: string, pos?: number) {
  const inKey = pos !== undefined && /(?:^|\n)\s*key\s*:\s*\[[^\]]*$/.test(source.slice(0, pos));
  return [...captureBindings(source, pos, inKey).keys()];
}

export function inspectionAt(check: CheckedSource | null | undefined, source: string, pos: number) {
  if (check?.source !== source || !check.inspections?.length) return null;
  // A key precedes the declaration whose results it projects.
  const line = source.slice(source.lastIndexOf("\n", pos - 1) + 1, pos);
  const headers = check.headers ?? [...declarationHeaders(source)];
  const name = /^\s*key\s*:/.test(line)
    ? headers.find(header => header.from > pos)?.name
    : definitionInHeaders(headers, pos);
  return check.inspections.find(item => item.name === name) ?? null;
}

export function widthText({min, max}: Width) {
  if (min === 1 && max === 1) return t("editor.one_token");
  const width = max == null ? min + "+" : min === max ? min : min + "–" + max;
  return t("editor.token_width", {width});
}

export function bindingText(binding: Binding): string;
export function bindingText(binding: DraftBinding): string | undefined;
export function bindingText(binding: DraftBinding) {
  switch (binding.kind) {
    case "token":
    case "span": return widthText(binding);
    case "node": return t("editor.binding_node");
    case "edge": return t("editor.binding_edge");
    case "count": return t("editor.binding_count");
    case "measure": return t("editor.binding_measure");
  }
}

// Incomplete drafts have no compiler result. Only infer widths for simple
// sequences of token tests. Leave unresolved references and alternatives open.
function draftBindings(source: string, pos: number, inKey: boolean): DraftBinding[] {
  const code = maskLiterals(source);
  const local = bindingBody(localDefinition(code, pos));
  const facts = new Map<string, Binding>();
  for (const match of local.matchAll(/\(\?<\s*([\p{L}\p{N}_]+)\s*>\s*((?:\[[^\]]*\]\s*)+)([+*?]|\{\s*(\d+)\s*(,\s*(\d*)\s*)?\})?\s*\)/gu)) {
    const [, name, tests, repeat, lower, range, upper] = match;
    // The quantifier applies only to the final token test.
    const fixed = tests.match(/\[/g)!.length - 1;
    const min = fixed + (lower ? Number(lower) : repeat === "*" || repeat === "?" ? 0 : 1);
    const max = range ? (upper ? fixed + Number(upper) : null)
      : lower ? min : repeat === "*" || repeat === "+" ? null : fixed + 1;
    facts.set(name, {name, kind: min === 1 && max === 1 ? "token" : "span", min, max});
  }
  const clause = local.search(/\bwhere\s/);
  for (const match of local.matchAll(/\(\?<\s*([\p{L}\p{N}_]+)\s*>/gu)) {
    if ((clause < 0 || match.index < clause) && !/(?:->|<-\[[^\]]*\]-)\s*$/.test(local.slice(0, match.index))) continue;
    facts.set(match[1], { name: match[1], kind: "node" });
  }
  return [...scopedBindings(code, local, inKey).keys()].map(name => facts.get(name) ?? {name});
}

export function captureChoices(source: string, pos: number, context: Cursor, check: CheckedSource | null | undefined) {
  const prefix = source.slice(0, context.from);
  const inKey = /(?:^|\n)\s*key\s*:\s*\[[^\]]*$/.test(prefix);
  const repeat = context.kind === "same-as-arg" || /\bsame_as\s*\(\s*\$$/.test(prefix);
  const interval = /\b(?:span|same_entity|relation)\s*\([^()]*$/.test(prefix);
  const surface = /\b(?:alternate|count|mean|max|depth|basic_head)\s*\(\s*\(?\s*\$$/.test(prefix);
  const bindings = inspectionAt(check, source, pos)?.bindings ?? draftBindings(source, pos, inKey);
  // next_word and included fragments allow forward references.
  let available: Map<string, string> | undefined;
  if (!inKey && context.kind !== "next-word-arg" && (repeat || bindings.some(b => b.kind === "node"))) {
    const code = maskLiterals(source);
    available = scopedBindings(code, bindingBody(localDefinition(code.slice(0, context.from), context.from)), false);
  }
  const choices = bindings.filter(b => {
    if (inKey) return true;
    if (available && (repeat || b.kind === "node") && !available.has(b.name)) return false;
    if (!b.kind || b.kind === "token") return true;
    if (interval) return b.kind === "span";
    if (repeat) return b.kind === "span" && b.min >= 1 && b.max != null && b.max <= 8;
    return !surface && b.kind === "node";
  });
  return {
    captures: choices.map(b => b.name),
    captureInfo: new Map(choices.map(b => [b.name, bindingText(b)])),
    countHead: choices.find(b => b.kind !== "node")?.name ?? null,
  };
}

const PATH_START = /^\s*(enhanced\s+)?path\(/;

function dependencyContext(source: string, start: number, close: number, pos: number, from: number, word: string): Cursor | null {
  const arrow = source.slice(start + 2, pos);
  const end = close - (start + 2);
  const regular = PATH_START.test(arrow);
  const prefix = source.slice(0, start).trimEnd();
  const binder = prefix.match(/(?:\(\?<\s*([\p{L}\p{N}_]+)\s*>\s*\[[^\]]*\]\s*\)|([\p{L}\p{N}_]+)\s*:\s*\[[^\]]*\])$/u);
  const compact = binder ? /(?:^|:=)\s*$/.test(prefix.slice(0, binder.index))
    : prefix.endsWith("]") || prefix.endsWith("<");
  const head = prefix.match(/\$([\p{L}\p{N}_:]+)$/u);
  const binding = !!binder && !compact;
  if (!compact && !head && !binding && !prefix.endsWith(")")) return null;
  const counted = /\b(?:count|mean|max)\s*\(\s*\(?\s*\$[\p{L}\p{N}_:]+$/u.test(prefix);
  if (end < 0) {
    if (/(?:^|[\s|+(^])family\([a-z0-9_]*$/.test(arrow)) return { kind: "relation", family: true, from, word };
    const term = arrow.match(/(?:^|[\s|+(^])([@\p{L}\p{N}_:*]*)$/u)?.[1];
    if (term === undefined || (!regular && /\bas\s/.test(arrow))) return { kind: "none", from, word };
    if (term.startsWith("@")) return { kind: "relation-set", from, word };
    const beforeTerm = arrow.slice(0, arrow.length - term.length).trim();
    const modifiers = !compact && !counted && !beforeTerm;
    return { kind: "relation", word: term, from: pos - term.length, regular, modifiers,
      inverse: beforeTerm.endsWith("^"), allowPath: modifiers || (!compact && !counted && beforeTerm === "enhanced"),
      alternative: arrow.includes("|") };
  }
  const tail = arrow.slice(end + 1);
  const incoming = prefix.endsWith("<");
  if (!tail || (!incoming && tail === "-")) return { kind: "none", from, word };
  if (!/^->?\s*\$?[\p{L}\p{N}_]*$/u.test(tail)) return null;
  const label = arrow.slice(0, end).trim();
  const enhanced = /^enhanced[\s*+]/.test(label);
  const path = regular || label.includes("+");
  const negative = /\bnot\s+(?:\$[\p{L}\p{N}_:]+|basic_head\([^)]*\))$/u.test(prefix);
  return { kind: "endpoint", from, word, compact, incoming, counted, enhanced, path, regular, negative, binding,
    head: head?.[1] ?? binder?.[1] ?? binder?.[2], dollar: source[from - 1] === "$" };
}

// Where is the cursor? Pure textual analysis (robust on the incomplete input
// typical while typing, where the parse tree is mostly ERROR nodes). The
// scanner skips `#` line comments and `/regex/` literals so brackets inside
// them do not disturb the nesting state.
export function patternCompletionContext(source: string, pos: number): Cursor {
  let from = pos;
  while (from > 0 && WORD_CHAR.test(source[from - 1])) from--;
  const word = source.slice(from, pos);
  const before = source[from - 1];

  const lineStart = source.lastIndexOf("\n", Math.max(0, from - 1)) + 1;
  const keyPrefix = source.slice(lineStart, from);
  const keyList = keyPrefix.match(/^\s*key\s*:\s*\[([^\]]*)$/u);
  if (keyList) {
    if (before === "$") return { kind: "capture", from, word };
    const current = keyList[1].split(",").at(-1)!.trimStart();
    if (/^\$[\p{L}\p{N}_]+\.[\p{L}\p{N}_]*$/u.test(current)) {
      return { kind: "key-capture-segment", from, word };
    }
    if (/^\$[\p{L}\p{N}_]+\.[\p{L}\p{N}_]+\.[\p{L}\p{N}_]*$/u.test(current)) {
      return { kind: "key-capture-attribute", from, word };
    }
    if (current === "" || /^[\p{L}\p{N}_]*$/u.test(current)) {
      return { kind: "key-match-attribute", from, word };
    }
    return { kind: "none", from, word };
  }

  let bracketDepth = 0;
  let parenDepth = 0;
  let lastBoundary = -1; // last of [ ( & | , { outside comments/regex
  let lastOpenParenOwner = null; // identifier directly before the innermost unmatched (
  let edgeStart = -1;
  let edgeEnd = -1;
  let i = 0;
  while (i < from) {
    const ch = source[i];
    if (ch === "#") {
      const newline = source.indexOf("\n", i);
      if (newline < 0 || newline >= from) return { kind: "none", from, word };
      i = newline + 1;
      continue;
    }
    if (ch === "/") {
      // Treat as a regex literal and skip to its unescaped closing slash.
      let j = i + 1;
      while (j < from && (source[j] !== "/" || source[j - 1] === "\\")) j++;
      if (j >= from) return { kind: "none", from, word }; // inside an open regex
      i = j + 1;
      continue;
    }
    if (ch === "[") {
      if (!bracketDepth) {
        edgeStart = source[i - 1] === "-" ? i - 1 : -1;
        edgeEnd = -1;
      }
      bracketDepth++;
      lastBoundary = i;
    }
    else if (ch === "]") {
      bracketDepth = Math.max(0, bracketDepth - 1);
      if (!bracketDepth) edgeEnd = i;
    }
    else if (ch === "(") {
      parenDepth++;
      lastBoundary = i;
      let k = i - 1;
      while (k >= 0 && WORD_CHAR.test(source[k])) k--;
      lastOpenParenOwner = source.slice(k + 1, i) || lastOpenParenOwner;
    } else if (ch === ")") {
      parenDepth = Math.max(0, parenDepth - 1);
      if (parenDepth === 0) lastOpenParenOwner = null;
    } else if (ch === "&" || ch === "|" || ch === "," || ch === "{") {
      lastBoundary = i;
    }
    i++;
  }

  if (edgeStart >= 0 && bracketDepth < 2) {
    const edge = dependencyContext(source, edgeStart, edgeEnd, pos, from, word);
    if (edge && "regular" in edge && edge.regular && bracketDepth && !parenDepth) return { kind: "none", from, word };
    if (edge) return edge;
  }
  if (before === "@") {
    if (/^\s*use\s+@$/.test(keyPrefix)) return { kind: "bundle", from, word };
    const prefix = source.slice(0, from - 1);
    const policyOperand = /\bwith\s*:\s*$/.test(prefix);
    let kinds;
    if (/\bin\s+$/.test(prefix)) kinds = ["set"];
    else if (bracketDepth || /^\s*skip\s*:\s*@$/.test(keyPrefix) || /^\s*test\s+[^:=]+:=/m.test(localDefinition(prefix, from))) kinds = ["test"];
    else if (/\b(resolve|detach)\s+$/.test(prefix)) kinds = ["pattern"];
    else if (/\b(exclude|require|admit)\s+$/.test(prefix)) kinds = ["pattern", "lexicon"];
    else if (policyOperand) kinds = ["pattern", "fragment", "lexicon"];
    else kinds = ["pattern", "fragment"];
    return { kind: "reference", kinds, from, word, policyOperand };
  }
  if (before === "%") return { kind: "group", from, word };
  if (parenDepth && lastOpenParenOwner === "next_word") {
    const args = source.slice(0, from).match(/\bnext_word\(\s*(?:\$([\p{L}\p{N}_:]+)\s*,\s*)?\$?$/u);
    if (args) return { kind: "next-word-arg", first: args[1], dollar: before === "$", from, word };
  }
  if (!bracketDepth && before === "!") return { kind: "negative-assertion", from: from - 1, word: "!" + word };
  if (before === "$") return { kind: /\bas\s+\$$/.test(keyPrefix) ? "none" : "capture", from, word };
  if (!bracketDepth && !parenDepth) {
    const prefix = source.slice(0, from);
    if (/\bwhere\s+$/.test(prefix)) return { kind: "where", from, word };
    if (/(?:,\s*|\bnot\s+)$/.test(prefix) && /\bwhere\s/.test(localDefinition(prefix, from))) {
      return { kind: "where", from, word, negative: /\bnot\s+$/.test(prefix) };
    }
  }
  const segment = source.slice(lastBoundary + 1, from);
  const guard = edgeStart >= 0 && bracketDepth === 2 && source.slice(edgeStart + 2, from).match(PATH_START);
  if (bracketDepth > 0 && (source[lastBoundary] === "{" || source[lastBoundary] === ",")) {
    const list = source.slice(0, lastBoundary + 1).match(/([\p{L}\p{N}_.]+)\s+(?:not\s+)?in\s*\{[^{}\]]*$/u);
    if (list) {
      const kind = list[1] === "upos" ? "pos-value" : list[1] === "dep.rel" ? "rel-value" : "none";
      return { kind, from, word };
    }
  }
  const assignment = segment.match(/^\s*([\p{L}\p{N}_.]+)\s*=\s*$/u);
  if (assignment && (bracketDepth > 0 || parenDepth > 0)) {
    const attribute = assignment[1].toLowerCase();
    if (guard && attribute === "node.kind") return { kind: "node-kind", enhanced: !!guard[1], from, word };
    if (attribute === "upos") return { kind: "pos-value", from, word };
    if (attribute === "dep.rel") return { kind: "rel-value", from, word };
    if (attribute === "by") return { kind: "by-value", from, word };
    return { kind: "none", from, word };
  }
  if (parenDepth > 0 && lastOpenParenOwner === "same_as" && segment.trim() === "") {
    return { kind: "same-as-arg", from, word };
  }
  if (bracketDepth > 0) {
    if (guard && segment.trim() === "") return { kind: "attribute", node: true, from, word };
    return segment.trim() === "" ? { kind: "attribute", from, word } : { kind: "none", from, word };
  }
  if (parenDepth > 0) return { kind: "none", from, word };

  let block;
  for (const match of source.slice(0, from).matchAll(/^[ \t]*(defaults|schema|bundle|end)\b(?!\s*:=)/gm)) {
    block = match[1];
  }
  if (block && block !== "end") return { kind: "metadata-key", block, from, word };

  return { kind: "top-level", from, word };
}

function describeKind(kind: string, verbose: boolean, locale = "en") {
  return help(describeKindText(kind, verbose), locale);
}
function describeKindText(kind: string, verbose: boolean) {
  switch (kind) {
    case "test":
      return "test (token condition)";
    case "group":
      return "group (policy subject)";
    case "bundle":
      return "bundle (shared metadata)";
    case "fragment":
      return verbose ? "fragment (reusable; emits no matches)" : "fragment (emits nothing)";
    case "lexicon":
      return verbose ? "lexicon (authored-term inventory; emits occurrences)" : "lexicon";
    case "set":
      return verbose ? "set (named values; emits no matches)" : "set (named values)";
    default:
      return verbose ? "pattern (emits matches)" : "pattern";
  }
}

function familyHelp(term: string, locale: string) {
  const base = term.replace(/:?\*$/, "");
  if (term.endsWith(":*")) return locale === "ja" ? `${base} の下位分類のみ` : `${base} subtypes only`;
  return locale === "ja" ? `${base} とその下位分類` : `${base} and its subtypes`;
}

function endpointHelp(context: Endpoint) {
  if (context.negative) return "Require no matching dependent";
  if (context.incoming) return "Return the dependent and bind its head as $head";
  return "Return once per head with a matching dependent";
}

export function patternCompletionOptions(context: Completion, env: CompletionEnvironment = { definitions: [], captures: [] }): Option[] {
  const locale = env.locale ?? currentLocale(), attributes = patternAttributes(env.tokenKeys);
  const say = (text: string) => help(text, locale);
  const projection = locale === "ja" ? "キーの値: " : "key projection: ";
  switch (context.kind) {
    case "relation-set":
      return env.definitions.filter(d => d.kind === "set")
        .map(d => ({ label: d.name, type: "variable", info: describeKind("set", false, locale) }));
    case "relation": {
      const options: Option[] = attributeValueNames("dep.rel", locale)
        .filter(([name]) => name !== "ROOT" && name !== "root")
        .map(([label, info]) => ({ label, type: "enum", info }));
      if (context.family) return options.filter(o => /^[a-z][a-z0-9_]*$/.test(o.label))
        .map(o => ({ ...o, info: familyHelp(o.label, locale) }));
      const base = context.word.match(/^[a-z][a-z0-9_]*/)?.[0];
      if (base && options.some(o => o.label === base)) {
        options.push({ label: `family(${base})`, type: "function", info: familyHelp(base, locale) },
          { label: base + ":*", type: "enum", info: familyHelp(base + ":*", locale) });
      } else {
        options.push({ label: "family", template: "family(${obj})", type: "function",
          info: say("Match a label and its subtypes on one edge") });
      }
      if (context.regular || !context.alternative) {
        options.push({ label: context.regular ? "." : "*", type: "operator", info: say("Any dependency label") });
      }
      if (context.regular && !context.inverse) {
        options.push({ label: "^", type: "operator", info: say("Follow an edge to its head") });
      }
      if (context.allowPath) options.push({ label: "path", type: "function",
        template: "path(${xcomp}* ${obj})", info: say(PATH_HELP) });
      if (context.modifiers) options.push(
        { label: "enhanced", apply: "enhanced ", type: "keyword", info: say("Search enhanced dependencies") },
        { label: "+", apply: "+ ", type: "operator", info: say("Follow one or more edges") },
      );
      return options;
    }
    case "next-word-arg":
      return env.captures.filter(name => name !== context.first)
        .map(name => ({ label: context.dollar ? name : "$" + name, type: "variable", info: env.captureInfo?.get(name) ?? say(NEXT_WORD_HELP) }));
    case "where":
    case "endpoint": {
      const options: Option[] = context.compact || context.counted ? [] : env.captures
        .filter(name => context.regular || name !== context.head)
        .map(name => ({ label: context.dollar ? name : "$" + name, type: "variable", info: env.captureInfo?.get(name) ?? say("named capture") }));
      if (context.dollar || (context.kind === "where" && context.negative)) return options;
      if (context.kind === "where") {
        const [first, next] = env.captures;
        if (next) options.push({ label: "next_word", template: "next_word($${" + first + "}, $${" + next + "})",
          type: "function", info: say(NEXT_WORD_HELP) });
        const head = env.countHead === undefined ? env.captures[0] : env.countHead;
        if (!head) return options;
        options.push({ label: "count", template: "count($${" + head + "} -[${obj}]-> []) as $${n}",
          type: "function", info: say("Count matching dependents, including zero") });
        return options;
      }
      if (!context.enhanced && !context.path && !context.binding) {
        if (!context.counted) options.push({ label: "_", type: "keyword", info: say(endpointHelp(context)) });
        options.push({ label: "[]", template: "[${}]", type: "function",
          info: say(context.counted ? "Count matching dependents, including zero" : endpointHelp(context)) });
      }
      if (!context.negative && !context.counted && (!context.binding || context.enhanced || context.path)) {
        options.push({ label: "name:[]", template: "${name}:[${}]", type: "function",
          info: say("Bind a word and return one match per assignment") });
      }
      if (context.enhanced) options.push({ label: "basic_head", template: "basic_head($${name})", type: "function",
        info: say("Use a captured token’s basic head") });
      return options;
    }
    case "key-match-attribute":
    case "key-capture-attribute":
      return attributes.map(([name, info]) => ({
        label: name,
        type: "property",
        info: `${projection}${say(info)}`,
      }));
    case "key-capture-segment":
      return [
        ...attributes.map(([name, info]) => ({
          label: name,
          type: "property",
          info: `${locale === "ja" ? "キャプチャのキーの値: " : "capture key projection: "}${say(info)}`,
        })),
        ...PATTERN_KEY_COMPONENTS.map(([name, info]) => ({
          label: name,
          type: "enum",
          info: say(info),
          apply: `${name}.`,
        })),
      ];
    case "node-kind":
      return (context.enhanced ? ["word", "empty"] : ["word"]).map(label => ({ label, type: "enum" }));
    case "attribute":
      return (context.node ? [...attributes, ...NODE_ATTRIBUTES] : attributes).map(([name, info]) => ({
        label: name,
        type: "property",
        info: say(info),
        apply: `${name}=`,
      }));
    case "pos-value":
    case "rel-value":
      return attributeValueNames(context.kind === "pos-value" ? "upos" : "dep.rel", locale).map(([value, info]) => ({ label: value, type: "enum", info }));
    case "by-value":
      return attributes.map(([value]) => ({
        label: value,
        type: "enum",
        info: say(PATTERN_BY_VALUE_DOCS[value] ?? "same_as comparison attribute"),
      }));
    case "bundle":
    case "group":
      return [...new Set([...(env.symbols ?? []), ...(env.definitions ?? [])]
        .filter((symbol) => symbol.kind === context.kind)
        .map((symbol) => symbol.name))]
        .map((label) => ({ label, type: "variable", info: describeKind(context.kind, false, locale) }));
    case "reference":
      return env.definitions
        .filter(({ kind, parameter }) => context.kinds.includes(kind) && !(context.policyOperand && parameter))
        .map(({ name, kind, parameter }) => ({
          label: name,
          type: "variable",
          info: describeKind(kind, false, locale),
          template: parameter ? name + "(=${" + parameter + "})" : undefined,
        }));
    case "capture":
      return env.captures.map((name) => ({
        label: name,
        type: "variable",
        info: env.captureInfo?.get(name) ?? say("named capture"),
      }));
    case "same-as-arg":
      return env.captures.map((name) => ({
        label: `$${name}`,
        type: "variable",
        info: env.captureInfo?.get(name) ?? say("captured span to repeat"),
      }));
    case "metadata-key":
      return (context.block === "defaults" ? PATTERN_METADATA_KEYS : DESCRIPTIVE_METADATA_KEYS).map(([name, info]) => ({
        label: name,
        type: "property",
        info: say(info),
        apply: `${name}: `,
      }));
    case "negative-assertion":
    case "top-level":
      return PATTERN_TOP_LEVEL
        .filter(entry => context.kind !== "negative-assertion" || entry.label.startsWith("!"))
        .map(entry => ({ ...entry, info: say(entry.info) }));
    default:
      return [];
  }
}

// Documentation for the token under `pos`, for hover tooltips. Pure textual
// analysis like patternCompletionContext: tolerant of incomplete input, and
// returns null inside `#` comments where no documentation applies.
export function patternHoverInfo(source: string, pos: number, locale = currentLocale()) {
  const say = (text: string) => help(text, locale);
  if (pos < 0 || pos > source.length) return null;
  const lineStart = source.lastIndexOf("\n", Math.max(0, pos - 1)) + 1;
  if (source.slice(lineStart, pos).includes("#")) return null;
  const lineEnd = source.indexOf("\n", pos);
  const line = source.slice(lineStart, lineEnd < 0 ? source.length : lineEnd);
  const offset = pos - lineStart;
  if (source[pos] === "<" && /\$[\p{L}\p{N}_:]+\s*$/u.test(source.slice(0, pos)) && /^<\s*\$/.test(source.slice(pos))) {
    return { from: pos, to: pos + 1, title: "<",
      detail: say("The left word must precede the right word. Other words may intervene.") };
  }
  const binder = line.slice(0, offset).match(/\(\?<\s*[\p{L}\p{N}_]*$/u);
  const start = binder ? lineStart + binder.index! : pos;
  if (binder || source[pos] === "_" || source[pos] === "[") {
    const context = patternCompletionContext(source, start);
    if (context.kind === "endpoint" && !context.counted && !context.word) {
      const title = binder ? source.slice(start).match(/^\(\?<[^>]*>/)?.[0] : source[pos];
      if (title) return { from: start, to: start + title.length, title,
        detail: say(binder ? "Bind a word and return one match per assignment" : endpointHelp(context)) };
    }
  }
  const token = [...maskLiterals(line).matchAll(/!(?:preceded_by|followed_by)\b|(?:unidic\.|dep\.|conllu\.|feat\.|node\.)?[\p{L}\p{N}_]+(?:[:-][\p{L}\p{N}_]+)*/gu)]
    .find(({ 0: word, index }) => index <= offset && offset <= index + word.length);
  if (!token) return null;
  const [word] = token;
  const from = lineStart + token.index;
  const to = from + word.length;
  const inKeyProjection = /^\s*key\s*:\s*\[[^\]]*$/u.test(source.slice(lineStart, from));

  if (/^\s*:\s*\[/.test(source.slice(to))) {
    const prefix = maskLiterals(source.slice(0, from));
    const local = localDefinition(prefix, from);
    if (local.includes(":=")) {
      const endpoint = patternCompletionContext(source, from).kind === "endpoint" || /\bwhere\s/.test(local);
      return { from, to, title: word, detail: say(endpoint
        ? "Bind a word and return one match per assignment" : "Capture one token as $name.") };
    }
  }
  const marker = source[from - 1];
  const feature = source.slice(0, from).match(/[a-z0-9_*)](@!?)$/);
  if (feature) {
    const term = source.lastIndexOf("-[", from);
    if (term > source.lastIndexOf("]", from) && patternCompletionContext(source, term + 2).kind === "relation") {
      return { from: from - feature[1].length, to, title: feature[1] + word,
        detail: say(feature[1] === "@!" ? "Match a relation without this deep feature" : "Match a relation with this deep feature") };
    }
  }
  if (marker === "%") {
    return { from: from - 1, to, title: marker + word, detail: describeKind("group", true, locale) };
  }
  if (marker === "@") {
    const kind = patternCompletionContext(source, from).kind;
    const key = symbolKey(word, kind);
    const definition = patternDefinitions(source).find(entry => symbolKey(entry.name, entry.kind) === key);
    return {
      from: from - 1,
      to,
      title: marker + word,
      detail: definition
        ? describeKind(definition.kind, true, locale)
        : say("no such definition in this document"),
    };
  }
  if (marker === "$") {
    const names = captureBindings(source, from, true);
    return {
      from: from - 1,
      to,
      title: `$${word}`,
      detail: say(names.get(word) ?? "no capture with this name in this definition"),
    };
  }

  if (word === "count" && /^\s*\(\s*\$/.test(source.slice(to))) {
    return { from, to, title: word, detail: say("Count matching dependents, including zero") };
  }
  const familyStart = source.endsWith("family(", from) ? from - "family(".length : from;
  const family = source.slice(familyStart).match(/^family\(([a-z][a-z0-9_]*)\)/);
  const relation = patternCompletionContext(source, familyStart);
  const inRelation = relation.kind === "relation";
  if (family && (inRelation || /\bset\s+\S+\s*:=\s*\{[^}]*$/u.test(source.slice(0, familyStart)))) {
    return { from: familyStart, to: familyStart + family[0].length,
      title: family[0], detail: familyHelp(family[1], locale) };
  }
  if (inRelation) {
    if (word === "path" && source[to] === "(" && relation.allowPath) {
      return { from, to, title: word, detail: say(PATH_HELP) };
    }
    if (relation.regular) {
      const repeat = { "*": "Follow this step zero or more times", "+": "Follow this step one or more times",
        "?": "Follow this step at most once" }[source[to]];
      if (repeat) return { from, to: to + 1, title: word + source[to], detail: say(repeat) };
      if (marker === "^") return { from: from - 1, to, title: "^" + word, detail: say("Follow an edge to its head") };
    }
    const suffix = source.slice(to).match(/^:?\*/)?.[0];
    if (suffix) return { from, to: to + suffix.length, title: word + suffix, detail: familyHelp(word + suffix, locale) };
    const named = attributeValueNames("dep.rel", locale).find(([label]) => label === word);
    if (named) return { from, to, title: word, detail: named[1] };
  }

  if (inKeyProjection) {
    const component = PATTERN_KEY_COMPONENTS.find(([name]) => name === word);
    if (component) return { from, to, title: word, detail: say(component[1]) };
    const attribute = PATTERN_ATTRIBUTES.find(([name]) => name === word);
    if (attribute) {
      return { from, to, title: word, detail: `${locale === "ja" ? "キーの値: " : "Key projection: "}${say(attribute[1])}` };
    }
  }

  // Attribute value: the word directly follows `attr=`.
  const before = source.slice(Math.max(0, from - 40), from);
  const valueOf = before.match(/([\p{L}\p{N}_.]+)\s*=\s*$/u);
  if (valueOf) {
    const attribute = valueOf[1].toLowerCase();
    if (Object.hasOwn(VALUE_SETS, attribute) || attribute.startsWith("unidic.")) {
      const named = attributeValueNames(attribute, locale).find(([name]) => name === word);
      return named ? { from, to, title: `${attribute}=${word}`, detail: named[1] } : null;
    }
    if (attribute === "by") {
      const detail = PATTERN_BY_VALUE_DOCS[word];
      return detail ? { from, to, title: `by=${word}`, detail: say(detail) } : null;
    }
    return null;
  }

  // Attribute name: the word is directly followed by `=`.
  if (/^\s*=/.test(source.slice(to, to + 4))) {
    if (word === "by") {
      return { from, to, title: "by=", detail: say("same_as comparison projection: any canonical schema key.") };
    }
    const attribute = PATTERN_ATTRIBUTES.find(([name]) => name === word) ?? NODE_ATTRIBUTES.find(([name]) => name === word);
    if (!attribute) return null;
    const example = PATTERN_ATTRIBUTE_EXAMPLES[word];
    return {
      from,
      to,
      title: word,
      detail: example ? `${say(attribute[1])} — ${locale === "ja" ? "例" : "e.g."} ${example}` : say(attribute[1]),
    };
  }

  // Keywords and call names, but not definition names (`name :=`).
  if (!/^\s*:=/.test(source.slice(to, to + 4))) {
    const lookup = word.startsWith("!") ? "not_" + word.slice(1) : word;
    const keyword = PATTERN_KEYWORD_DOCS.find(([name]) => name === lookup);
    if (keyword) return { from, to, title: word, detail: say(keyword[1]) };
  }
  return null;
}

// Is the cursor inside a call's argument list? Returns the call and which
// argument is active (top-level commas before the cursor), skipping comments
// and /regex/ literals and ignoring commas nested in [], {}, or deeper ().
export function patternSignatureContext(source: string, pos: number) {
  let bracketDepth = 0;
  let braceDepth = 0;
  const parens = []; // stack of { owner, at, commas }
  let i = 0;
  while (i < pos) {
    const ch = source[i];
    if (ch === "#") {
      const newline = source.indexOf("\n", i);
      i = newline < 0 ? pos : newline + 1;
      continue;
    }
    if (ch === "/") {
      let j = i + 1;
      while (j < pos && (source[j] !== "/" || source[j - 1] === "\\")) j++;
      if (j >= pos) return null; // inside an open regex literal
      i = j + 1;
      continue;
    }
    if (ch === "[") bracketDepth++;
    else if (ch === "]") bracketDepth = Math.max(0, bracketDepth - 1);
    else if (ch === "{") braceDepth++;
    else if (ch === "}") braceDepth = Math.max(0, braceDepth - 1);
    else if (ch === "(") {
      let k = i - 1;
      while (k >= 0 && WORD_CHAR.test(source[k])) k--;
      parens.push({ owner: source.slice(k + 1, i), at: i, commas: 0 });
    } else if (ch === ")") {
      parens.pop();
    } else if (ch === "," && parens.length > 0 && bracketDepth === 0 && braceDepth === 0) {
      parens[parens.length - 1].commas++;
    }
    i++;
  }
  const open = parens[parens.length - 1];
  if (!open || !PATTERN_SIGNATURES[open.owner]) return null;
  const signature = PATTERN_SIGNATURES[open.owner];
  return {
    name: open.owner,
    parenPos: open.at,
    argIndex: Math.min(open.commas, signature.params.length - 1),
    signature,
  };
}
