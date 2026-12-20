# yomiyasu 3.4.1・natural-japaneseからの取り込み（2026-12-05、suikoの未リリース版）

「取り込める機能は全て取り込む」方針で、[yomiyasu](https://github.com/nanaism/yomiyasu)（3.4.1、`3979c75`）と[natural-japanese](https://github.com/coji/natural-japanese)（`840bd40`、2026-12-05の時点で最新）の検出のうち、suikoにないものを実装し、既存の評価集合で測った記録。どちらもMITライセンスで、コードは写していない。前回までの比較は[2026-11-15](competitive-review-2026-11-15.md)と[natural-japanese-2026-11-13](natural-japanese-2026-11-13/README.md)にある。

## 取り込んだもの

| 元 | suikoでの形 |
| --- | --- |
| yomiyasu diff（3.2.0の`quantifier`・`deadline`・`choice`の`one_to_all`、3.3.0〜3.4.1の入れ子の主語・話題ごとの入れ替わり・24時制） | `diff`の`quantifier_removed`・`deadline_removed`・`role_swapped`・`value_swapped`（warn）。`choice_changed`に「AかB」→「AとB」、`number_changed`に午前・午後の24時制への書き換えを足した |
| yomiyasu lint `bare_verb_chain`・`copy_comma_noun`・`dash_insertion`・`dash_list_ending`・`trailing_colon` | 同名の規則（評価中、確度low、info） |
| natural-japanese `negation_repetition` | 同名の規則（評価中、確度low、info）。文書に1件、対応行を返す |
| yomiyasu `ai_phrase`の「多岐にわたる」「が求められている」 | `stock_expression`（評価中、確度low、info） |
| yomiyasu `meta_filler`・`translated_term` | `forbidden_phrase`に「正直に言うと」「本音を言うと」「避けたいのは」「見落とされがち」（info）と「ご質問ありがとうございます」（warn）、`translationese`に「に他なりません」「版を上げる」「回帰が出る」、`boilerplate_closing`に「参考になれば幸いです」 |

yomiyasuの3.2.0の`obligation`・`boundary`・`limiter`は、新しい候補にしなかった。suikoの既存の候補が同じ書き換えを示すことを確かめたためである。

- 「必須です」→「任意です」: `sentence_function_changed`と`certainty_changed`
- 「10MBを超える」→「10MB以上」: `number_changed`
- 「平日のみ」→「平日に」: `condition_changed`

## 手順

```sh
# 推敲の前後48組（yomiyasu 8394e09のtests/corpus。取得はyomiyasu-2026-11-06/README.md）
C=eval/yomiyasu-2026-11-06/upstream/tests/corpus
for a in $C/yomiyasu_rewritten/*.md; do b=$(basename $a .md)
  case $b in *_bl) src=$C/blacklist_ai/${b%_bl}.md;; *) src=$C/raw_ai/$b.md;; esac
  suiko diff $src $a --json | jq -r '.findings[]|.category+" "+.severity'
done | sort | uniq -c
# 人間95文書・AI 4文書。変更前（suiko main）と変更後の作業ツリーで実行して比べた
cargo +1.97 run --release -- report eval/corpus.toml --external
cargo +1.97 run --release -- report eval/corpus.toml --external --experimental
# 生成180文書（slop-2026-11-06）は各文書にsuiko lint --jsonを当てて規則ごとに数えた
```

## 結果

### diff: 推敲の前後48組

新しい4つの候補と`choice_changed`の拡張は、48組で0件だった。既存の候補の件数（カテゴリと重要度の組ごと）は、変更前と同じだった。yomiyasuの推敲は値や役の入れ替わりを含まないので、この集合では誤検知がないことだけを確かめた。正例はsuikoのテスト（`tests/diff.rs`）で固定した。

### lint: 人間95文書と生成180文書

| 規則 | 人間 95（件数） | 生成 180 |
| --- | --- | --- |
| `trailing_colon` | 8文書（132件） | 0 |
| `negation_repetition` | 9文書（9件） | 0 |
| `stock_expression` | 9文書（13件） | 0 |
| `dash_insertion` | 2文書（5件） | 0 |
| `bare_verb_chain`・`copy_comma_noun`・`dash_list_ending` | 0 | 0 |

- 既存の規則の既定の件数（`report`の既定）は、変更前と同じだった。`forbidden_phrase`・`translationese`・`boilerplate_closing`に足した語は、人間95文書で新しい文書に当たらなかった。
- 「多岐にわたる」「が求められている」は、最初は`revision_expression`に入れた。人間文書で1→10文書（業務文書28件のうち1→9文書）に増え、品質の条件（人間の文書での発火率の上限0.150）を超えたため、評価中の`stock_expression`へ分けた。
- `trailing_colon`の132件は、2026-11-15に測ったyomiyasuの`trailing_colon`（人間132件）と同じ件数だった。
- `negation_repetition`の9文書は、[natural-japaneseとの比較](natural-japanese-2026-11-13/README.md)で実験規則として測った値と同じだった。
- 生成180文書には、新しい規則が1件も当たらなかった。生成文書は比喩・文学・標語などの文体を指定した文書が中心で、AIの文一般の代表ではない。

## 扱い

新しいlintの規則は、どれも評価中（確度low）にした。ライブラリの`lint::analyze(.., false)`では出ないので、`quality`・`labeled`・`spans`の既定の値は変わらない。CLIは評価中の規則も既定で表示する（v0.4.3から）。既定の確度へ上げるか外すかは、正例と反例のラベル付き標本を足してから決める（suikoのTODO）。標本108件を足した結果は[calibration.md](calibration.md)の「取り込んだ評価中の7規則の標本」にある。

入れていないもの: 文書の種類ごとの規則（`slide_comma`、`--doc-type`）は、suikoの`--genre`に対応する種類がないため。diffの保証・再発防止の誓いの相手と中身の比べ（3.2.1〜3.4.1）と、条件の句にある語が文書から消えた候補（`condition`）は未実装。埋め込みモデル（natural-japaneseの`semantic.py`）とLLMの採点は、これまでどおり取り込まない。
