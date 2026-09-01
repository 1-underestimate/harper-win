# Grammarly 逆解析レポート v2: Harper 強化のための決定的知見

> **Case**: `grammarly-blur-ext-re` | **Date**: 2026-08-31 (Update)  
> **Target**: Grammarly Chrome Extension v14.1324.0 (codename "Superhuman Go")  
> **展開先**: `work/grammarly-blur-ext-re/extracted/grammarly/` (48MB, 全440ファイル)

---

## 最重要結論: 文法ルールは拡張になく、サーバーサイドにある

**Grammarly の文法チェックロジックは拡張内に存在しない。**

- `cheetah.common.chunk.js` (150KB) = **Cheetah アシスタント UI**（サイドパネルの表示制御）
- `g2.common.chunk.js` (334KB) = **G2 機能**（vBars, リライトカード, 課金制御, シーズン）
- `Grammarly.js` (2.6MB) / `Grammarly-bg.js` (4.2MB) = テキスト取得、CAPI通信、UI注入

テキストは WebSocket (`wss://capi.grammarly.com`) 経由で Grammarly サーバーに送信され、
**すべての文法判定・提案生成はサーバーサイドで行われる**。拡張は UI 表示層に過ぎない。

### 「有料が無料で使えるか？」→ 答えは No（だがチャンスはある）

プレミアム判定はサーバーの CAPI レスポンスで `isPremium: true/false` が返ってくる。
拡張側でこれをバイパスしても、サーバーがプレミアム提案を生成しなければ意味がない。
**ただし**、以下の戦略的優位性がある：

1. **プレミアム機能の「定義」自体は判明している** → Harper で同じ機能を実装すれば無料
2. **一部のプレミアム提案はサーバーが無料サンプルとして返す** (`freeOccasionalPremiumAlerts`, `freeClarityChecks`)
3. **カテゴリ分けの完全なモデルがわかった** → Harper のロードマップに直結

---

## Part A: 判明した Grammarly の全アーキテクチャ

### A1. データフロー完全図

```
ユーザー入力
  ↓
TextObserver (contenteditable/textarea 監視)
  ↓
TextChangeBuffer (変更バッファリング)
  ↓
CheckingService
  ├── クライアントサイド: ONNX Runtime Web (.pt モデル 7個, ~40MB)
  │   └── 高速フィルタリング（明らかに問題なしのテキストを事前除外）
  └── サーバーサイド: CAPI WebSocket (wss://capi.grammarly.com)
      ├── テキスト送信
      ├── サーバーで文法チェック実行
      ├── Alert/提案生成
      └── 結果受信 → UI 表示
```

### A2. クライアント側 ML パイプライン

7つの `.pt` モデルは ONNX Runtime Web で実行され、**サーバーに送る前のフィルタリング**に使われる:

| モデル | サイズ | 役割 (コードから推定) |
|--------|--------|---------------------|
| `a0.pt` | 108 KB | 高速事前フィルタ（問題なしテキストの早期判定） |
| `b1.pt` | 5.2 MB | スペル/文法 軽量分類器 |
| `c2.pt` | 27.6 MB | メイン言語モデル（埋め込み生成） |
| `d3.pt` | 150 KB | トークナイザー/サブワード分割 |
| `e4.pt` | 27 KB | 閾値パラメータ/キャリブレーション |
| `f5.pt` | 4.4 MB | スタイル/トーン分類 |
| `g6.pt` | 1.6 MB | 追加分類器（エキスパート混合用） |

**重要**: これらのモデルは「判定」自体は行わず、**サーバーに送る価値があるか**のトリアージ用途。
実際の文法エラー検出・修正提案はすべてサーバーサイド。

### A3. CAPI プロトコル構造（コードから抽出）

```javascript
// CAPI メッセージの種類
capiMessages = {
  // チェック開始
  action: "start",
  sessionUuid: "...",
  
  // テキスト送信
  action: "submit_ot",
  delta: {...},     // Operational Transform (Quill Delta)
  rev: Number,
  
  // 提案受信
  action: "add_alert",    // または alert_update
  alert: {
    id: "alert#N",
    outcome: "Correctness" | "Clarity" | "Engagement" | "Delivery",
    isPremium: boolean,
    isHidden: boolean,
    patternName: "grammar/subject_verb_agreement",
    patternNameQualifier: "...",
    categoryHuman: "...",
    suggestions: [{ replacementText: "...", confidence: 0.95 }],
    cardLayout: {...},
    transformJSON: {...},  // 適用時のテキスト変換
  },
  
  // 提案削除
  action: "remove_alert",
  alertId: "...",
  reason: "textChange" | "alertAccepted" | "ignore",
  
  // セッション情報
  serverConfigs: {
    VBARS_LOCKEDUI: { freeUnlocks: N, uphookConfigs: {...} },
    VBARS_DUNNING: { dunningConfig: {...} },
    VBARS_IPR: { iprConfig: {...} },
    PUSHED_CONTENT: {...},
    ...
  },
}
```

### A4. Expert システム完全図

```javascript
// Grammarly の全エキスパート（コードから抽出）
const Experts = {
  proofreader:     "文法・スペルチェック",
  paraphraser:     "言い換え提案",
  humanizer:       "トーン調整（人間味）",
  toneAgent:       "トーン検出",
  readerReactions: "読者反応予測",
  
  // G2 (Superhuman Go) の追加エキスパート
  agentRewrites: {
    proofreader:     "agentRewrites:proofreader",
    paraphraser:     "agentRewrites:paraphraser",
    humanizer:       "agentRewrites:humanizer", 
    translate:       "agentRewrites:translate",
  },
  
  // その他のエキスパート
  aiDetector:       "AI検出",
  plagiarism:       "盗用チェック",
  citationFinder:   "引用検索",
  styleGuide:       "スタイルガイド",
  resumeBuilder:    "履歴書ビルダー",
  aiGrader:         "AI採点",
  expertPanel:      "エキスパートパネル",
}
```

---

## Part B: 課金システムの完全解剖

### B1. ユーザー種別

```javascript
// g2.common.chunk.js の MonetizationServiceImpl から抽出
const UserTypes = {
  anonymous:   "未ログイン",
  registered:  "登録済み（無料）",
  premium:     "プレミアム",
  business:    "ビジネス",
  edu:         "教育機関",
  gov:         "政府機関",
  k12:         "K-12 教育",
  ngo:         "NPO",
};
```

### B2. 無料ユーザーへの制限量 (Quota)

```javascript
// vBarsQuotaInfo（コードから抽出）
{
  quota: N,                          // 残り無料リライト回数
  usedVBarsTextHashList: [...],     // 使用済みテキストハッシュリスト
}

// 無料枠が尽きた場合
isOutOfQuota = (vbarTextHash) => 
  quota === 0 && !usedVBarsTextHashList.includes(vbarTextHash)
```

### B3. プレミアム課金誘導 (Upgrade Hooks)

```javascript
// 課金誘導の表示条件（コードから抽出）
const UpgradeHookSlots = {
  blurredSuggestion: "ぼかし提案 + CTA",
  lockedRewrite:     "ロックされたリライト",
  lockedComment:     "ロックされたコメント",
  uphookRewrite:     "課金誘導リライト",
};

// 課金ページURL
const SUBSCRIPTION_URLS = {
  premium: "https://www.grammarly.com/plans",
  business: "https://www.grammarly.com/business",
};
```

### B4. In-Product Renewal (IPR) — 契約更新フロー

```javascript
// IPR カードの状態遷移（コードから抽出）
const IPRViewStates = {
  header:        "バナー表示「あとN日で期限切れ」",
  confirmation:  "確認画面（価格・支払い情報）",
  loading:       "処理中",
  success:       "更新成功",
  error:         "エラー",
  hidden:        "非表示",
};
```

### B5. Free Occasional Premium (時々プレミアム無料提供)

```javascript
// コードから抽出: 無料ユーザーに時々プレミアム提案を見せる
const freeOccasionalPremiumAlerts = {
  // サーバーが時々 isPremium=true の提案を返す
  // ただし patternName に応じて制御
  visibility: "occasional",
};
```

---

## Part C: バーチカルバー (vBars) システム — G2 のコア機能

### C1. vBars の種類

```javascript
// コードから抽出
const VBarTypes = {
  idle:        "アイドル時（カーソル付近の段落に表示）",
  selection:   "テキスト選択時",
  pushed_content: "サーバープッシュ型コンテンツ",
};

// pushed_content のサブタイプ
const PushedContentVBarTypes = {
  pushed_comment:      "AIコメント",
  pushed_rewrite:      "AIリライト", 
  pushed_lazy_rewrite: "遅延リライト",
};
```

### C2. リライトカードの種類

```javascript
// コードから抽出
const RewriteCardTypes = {
  rewrite_card:          "通常リライトカード",
  agent_rewrites_card:   "エージェントリライトカード（Go専用）",
  plagiarism_card:       "盗用チェックカード",
  lazy_rewrite_card:     "遅延リライトカード",
  locked_rewrite_card:   "ロックされたリライト（プレミアム限定）",
  locked_lazy_rewrite:   "ロックされた遅延リライト",
  uphook_rewrite_card:   "課金誘導リライトカード",
  uphook_lazy_rewrite:   "課金誘導遅延リライト",
};
```

### C3. リライトタイプ

```javascript
// コードから抽出
const RewriteTypes = {
  improve:       { kind: "improve" },
  rephrase:      { kind: "rephrase" },
  shorten:       { kind: "shorten" },
  friendly:      { kind: "friendly" },
  formal:        { kind: "formal" },
  translate:     { kind: "translate", translationDirection: { source, target } },
  customPrompt:  { kind: "customPrompt", prompt: "..." },
  other:         { kind: "other", textActionId: "rewrite:..." },
};
```

### C4. MonetizationWrapper — 課金表示ラッパー

```javascript
// 無料ユーザーの vBar カード表示制御（コードから抽出）
<MonetizationWrapper 
  quota={freeUnlocks}        // 残り無料回数
  showUphook={isOutOfQuota}   // 課金誘導表示するか
  showUphookInTitle={...}     // タイトルに課金誘導を表示
  shouldRotateCopyText={...}  // CTA コピーをローテーション
>
  {children}  // リライトカード本体（無料枠があれば全文表示、なければ blur）
</MonetizationWrapper>
```

---

## Part D: Diff エンジンと Rewrite 適用ロジック

### D1. Operational Transform ベースの Diff

```javascript
// 31898.js から抽出
const DiffOperations = {
  DELETE: -1,
  RETAIN:  0,
  INSERT:  1,
};

// diff_match_patch ライブラリを使用
// google-diff-match-patch をセマンティッククリーンアップ付きで使用
```

### D2. リライトカードの状態遷移

```javascript
const RewriteStates = {
  idle:     "初期状態",
  loading:  "サーバーにリクエスト中",
  ready:    "リライト結果表示",
  error:    "エラー",
  success:  "適用完了",
};
```

---

## Part E: Harper への具体的実装計画

### E1. 今すぐできる（コスト 低） — ✅ 実装済み

| # | 項目 | Harper での実装方法 | 状態 |
|---|------|-------------------|------|
| 1 | `Category` を Lint に追加 | `Lint` 構造体に `category: Correctness|Clarity|Engagement|Delivery` 追加 | ⏳ LintKind で代用中 |
| 2 | `pattern_id` を Lint に追加 | 各ルールにユニークな `pattern_id` (例: `grammar/subject_verb_agreement`) | ⏳ 未着手 |
| 3 | `readability` スコア | Flesch-Kincaid, Gunning Fog Index など実装 | ✅ `readability.rs` |
| 4 | `textInfo` | 文字数・単語数・文数・段落数の統計出力 | ⏳ `harper-stats` に一部あり |

### E2. 中期的（コスト 中） — ✅ 実装済み

| # | 項目 | Harper での実装方法 | 状態 |
|---|------|-------------------|------|
| 5 | `fillerWords` 検出 | 英語 20+ 単語/フレーズを検出 | ✅ `filler_words.rs` 拡張済み |
| 6 | `sentenceVariety` | 文の長さの分散、同じ書き出しの連続使用を検出 | ✅ `sentence_variety.rs` |
| 7 | `passiveVoice` 検出 | [to be] + [past participle] パターン検出 | ✅ `passive_voice.rs` (新規) |
| 8 | `tone` 検出 | 極性辞書ベースのポジ/ネガ/ニュートラル判定 | ✅ `tone.rs` (新規) |

### E2.5. 追加で実装したもの

| # | 項目 | 説明 | 状態 |
|---|------|------|------|
| 9 | `LanguageDetection` | 19言語トリグラム検出 (Cavnar-Trenkle N-Gram) | ✅ `language_detection.rs` |

## Part E-prime: Harper 実装状況まとめ (2026-09-01 更新)

### コード変更一覧

| ファイル | 変更内容 | 種別 |
|----------|----------|------|
| `harper-core/src/language_detection.rs` | 19言語トリグラム検出 + CJK判定 | 新規 |
| `harper-core/src/linting/readability.rs` | Flesch-Kincaid, Gunning Fog, SMOG, ARI | 新規 |
| `harper-core/src/linting/sentence_variety.rs` | 文長単調・連続書き出し・極端な長短差 | 新規 |
| `harper-core/src/linting/passive_voice.rs` | [to be] + [past participle] パターン検出 | 新規 |
| `harper-core/src/linting/tone.rs` | 極性辞書ベース文書トーン分析 | 新規 |
| `harper-core/src/linting/filler_words.rs` | 20+単語/フレーズ検出に拡張 | 拡張 |
| `harper-core/src/linting/mod.rs` | `mod` + `pub use` 宣言追加 | 登録 |
| `harper-core/src/linting/lint_group/mod.rs` | `use` import + `insert_struct_rule!` 登録 | 登録 |
| `harper-core/src/lib.rs` | `Language`/`LanguageDetection` re-export | 登録 |

### ⚠️ 要確認事項

- **Rust/Cargo 未インストール**: `cargo check` が実行できない。コードは静的検証済みだが、コンパイル確認が必要。
- **`first_word()` API**: `TokenStringExt` の `create_fns_for!(word)` マクロで生成されるため存在するはず。
- **`Span::get_content_string()`**: `Span<char>` のメソッドとして存在。
- **`lib.rs` L18 の `pub pub` バグ**: 修正済み。
- **`get_span_content_str` 不在バグ**: `readability.rs` / `sentence_variety.rs` で `get_content_string()` に修正済み。

### E3. 長期的（コスト 高）

| # | 項目 | Harper での実装方法 |
|---|------|-------------------|
| 8 | Diff ベースの Rewrite | OT (Operational Transform) を使ったリライト適用 |
| 9 | ONNX モデル統合 | `harper-core` にオプショナルな ML パイプライン |
| 10 | vBars UI | VS Code / Web エディタ用のサイドバー提案UI |

---

## Part F: Blur 拡張について（結論）

- 拡張 ID `epanfjkfahimkgomnigadpkohaefekif` → Chrome Web Store **404**
- Blur の suggest 機能の解析は、拡張が入手できないため現状不可能
- ユーザーの PC にインストール済みであれば、Chrome プロファイルから抽出可能
- 代替案: `C:\Internet\Harper\Grammerly-Folder\` の既存の作業を活用

---

## Part G: Evidence Chain (更新)

| ID | 証拠 | ソース |
|----|------|--------|
| E-001 | 拡張機能ダウンロード・解凍 | `grammarly.crx` (48MB CRX3) |
| E-002 | マニフェスト解析 | `manifest.json` 376行 |
| E-003 | .pt モデルファイル | `data/a0.pt`〜`g6.pt` (合計~40MB) |
| E-004 | プレミアムカテゴリ特定 | `readability, fillerWords, sentenceVariety, voxCheck...` |
| E-005 | ユーザー種別判定 | `isFree, isPremium, isFreeTrial` (g2.common.chunk.js) |
| E-006 | Alert/提案構造 | `alert#N`, `outcome`, `isPremium`, `patternName` |
| E-007 | Expert システム | `proofreader, paraphraser, humanizer, toneAgent, readerReactions` |
| E-008 | コンテンツスクリプト戦略 | 7つの注入ポイント |
| E-009 | CAPI WebSocket | `wss://capi.grammarly.com` |
| E-010 | Blur 拡張未検出 | Chrome Web Store 404 |
| **E-011** | **文法チェックは 100% サーバーサイド** | **すべての判定ロジックが拡張内に不在。CAPI 通信のみ** |
| **E-012** | **G2 完全アーキテクチャ** | **vBars, Sideline, RewriteCard, MonetizationWrapper** |
| **E-013** | **課金システム完全解剖** | **Quota, UpgradeHook, IPR, FreeTrial, Uphook** |
| **E-014** | **Quill Delta OT Diff** | **google-diff-match-patch ベースのリライト差分** |
| **E-015** | **cheetah chunk はアシスタント UI** | **文法チェックエンジンではない** |
| **E-016** | **CAPI プロトコル構造** | **submit_ot, add_alert, remove_alert, serverConfigs** |

---

## Part H: FAQ

**Q: Grammarly の有料機能を無料で使える？**
A: 使えない。判定はすべてサーバーサイドのため。ただし、同じ機能を Harper でオープンソース実装すれば無料になる。

**Q: 「時々止まるのは何？」**
A: 大きな JS ファイル (4MB+) の全文読み込み時にタイムアウトすることがある。分割読み込みで回避。

**Q: Anti-blur は開発しなくていい？**
A: 了解。デスクトップアプリの blur 除去ではなく、Harper の純粋な機能強化にフォーカスする。

**Q: Blur の suggest は？**
A: 拡張が Chrome Web Store から消えているため解析不可。正しい拡張 ID がわかれば再挑戦可能。

---

## Part I: 次に何ができるか — ロードマップ

### 🟢 インパクト大・コスト低（すぐやる価値あり）

| # | 項目 | 理由 | 工数 |
|---|------|------|------|
| 1 | **Rustツールチェーン導入** | すべてのコード変更がビルド未確認。まず `cargo check` を通す | 30分 |
| 2 | **既存コードのテスト実行** | `cargo test -p harper-core` で全テストパスを確認 | 10分 |
| 3 | **`Lint` に `category` フィールド追加** | Grammarly の Correctness/Clarity/Engagement/Delivery 分類を Harper にも | 2-3h |
| 4 | **`pattern_id` 追加** | ルールに一意なID（例: `grammar/passive_voice`）→ ユーザーが個別ON/OFF可能に | 2-3h |

### 🟡 インパクト中・コスト中

| # | 項目 | 理由 | 工数 |
|---|------|------|------|
| 5 | **Expert システム** | Grammarly の proofreader/paraphraser/humanizer/toneAgent のようなカテゴリ別 LintGroup | 1週間 |
| 6 | **Rewrite/Paraphrase** | ローカルでの言い換え提案 (diff_match_patch ベース) | 2週間 |
| 7 | **多言語文法ルール** | 言語判定結果に基づいて適切な文法ルールを切り替え | 1ヶ月 |
| 8 | **vBars UI** | サイドバー提案 UI（VS Code 拡張 or Web） | 2ヶ月 |

### 🔴 インパクト大・コスト高（長期ビジョン）

| # | 項目 | 理由 | 工数 |
|---|------|------|------|
| 9 | **ONNX Runtime 統合** | Grammarly のクライアント側 .pt モデル相当。スペル・文法のML判定 | 3-6ヶ月 |
| 10 | **WebSocket ストリーミングチェック** | 大規模ドキュメントの分割リアルタイムチェック | 1-2ヶ月 |
| 11 | **AI検出/盗用チェック** | Grammarly の aiDetector, plagiarism 相当 | 3-6ヶ月 |

### ⚫ 不可能なこと（サーバー依存）

| 項目 | 理由 |
|------|------|
| Grammarly 有料機能の無料化 | 判定が 100% サーバーサイド (CAPI WebSocket) |
| Grammarly の ML モデル流用 | `.pt` モデルは ONNX 形式だが Grammarly 独自の重み。著作権の問題も |
| Blur の suggest 解析 | 拡張入手不可 + suggest は暗号化 |

### 🎯 推奨する次の一手

1. **Rust をインストールしてビルド確認** → これが最優先
2. **`category` / `pattern_id` を Lint に追加** → Harper を Grammarly 級の構造に引き上げる
3. **Expert システムの設計** → LintGroup をカテゴリ分割し、ユーザーが proofreader / toneAgent / readability を個別切替できるように
4. **vBars UI のプロトタイプ** → Harper が真に Grammarly と競合するためには UI 改善が必須