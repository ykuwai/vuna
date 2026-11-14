# フォルダ表示・ホイール・マウスドラッグの改善

2026-11-14、`perf-wheel` worktree で実施。依存追加・UI 文言変更なし。

## 実装と判断

- `src/folder/background.rs`: 可視範囲優先、キャッシュ、近傍 2 ワーカーと遠方 1 ワーカーは既存だった。近傍の先読みを片側 96 → 24 件に縮小し、可視範囲が変わってから 160ms は新しいジョブを開始しない。通過中の項目のデコード開始を減らす。開始済みの処理は完走し、キャッシュ済み画像の表示は待たせない。低解像度の二段階生成は、再生成と再配置を増やすため採用しなかった。
- `src/photo/justified.rs`: フォルダ全体が同形かどうかで配置算法が切り替わっていた。このため、遠くの 1 件の寸法確定や項目追加でも、それ以前のカードの列数・高さ・位置が変わり得た。同形判定を行単位にし、同形行の幅・高さは従来どおり整数ピクセルに保つ。将来の行の寸法に依存しない。直前と同じ形の行の計算結果は再利用する。
- `src/photo/glide.rs`: グリッドの再生成時に届く幅または高さ 0 の一時的な viewport を無視する。最後の有効な配置とスクロール位置を保持し、空の配置を経由する再構築を防ぐ。
- `ui/photoview.slint`, `ui/playpage.slint`: 再生ページの動画上で、100% の下方向ホイールはページをスクロールする。ページ移動または動画からのページスクロールの後、300ms 静止するまでは方向が変わってもスクロールを継続する。静止後の新しい操作でズームに戻る。ミニプレーヤーや全画面にはページスクロールの転送を適用しない。動画下端のシークバー帯の判定は変更していない。
- `ui/prefs.slint`, `ui/shortcuts.slint`, `ui/playpage.slint`: `mouse-drag-pan-enabled: false` を設定。Slint 1.18.1 の Flickable 実装で、この設定はマウスの pan だけを止め、タッチ由来の pan とホイールを残すことを確認した。`interactive: false` はタッチまで止めるので使わない。新規の選択用共通コンポーネントは作らず、既存の TextInput 等の選択ジェスチャーを Flickable が奪わないようにした。通常の Text を新しく選択可能にする変更は含まない。

ソースのパスは、この文書では `crates/vuna-app/` を基準とする。

## 追加した回帰テスト

- `photo/justified.rs`: 600 件のうち末尾の寸法確定と 200 件の追加が、先頭 500 件の位置・寸法を変えないことを複数の幅で確認。
- `photo/glide.rs`: 一時的な 0 サイズの viewport で配置・高さ・表示位置を破棄しないこと。
- `folder/background.rs`: viewport 変更後の生成待機、同じ範囲の再通知とワーカーへの nudge が待機を延長しないこと。
- `play_page_tests.rs`: 実際の PointerScrolled イベントで、100% 下スクロール、方向反転、ページから動画への移動、静止後のズーム復帰を確認。設定画面は PointerPressed/Moved/Released でドラッグしても移動せず、ホイールでは移動することを確認。
- 新しい UI テスト 2 件は、既存の `lane_drag_tests.rs` のヘッドレス実行列に追加。

## 動画での測定

Apple Silicon 環境で、生成した 256 本の動画だけを使用。一時プロファイルは worktree 内に作成した。動画生成コマンドは次のとおり。

```sh
ffmpeg -hide_banner -loglevel error \
  -f lavfi -i testsrc2=size=320x180:rate=8 -t 64 \
  -c:v libx264 -preset ultrafast -g 2 \
  -f segment -segment_time 0.25 -reset_timestamps 1 \
  .validation/videos/clip-%03d.mkv
```

`scripts/bench-folder-thumbs.rs` で、既存の `vuna_player::Thumbnailer`、480px、2 ワーカーを使用し、可視範囲 100..130 と近傍の画像を距離順に生成。比較順序は旧→新→新→旧。共有 target の既存 rlib を読み取り専用でリンクし、ベンチマーク実行ファイルは worktree 内に作成した。

| 近傍範囲 | 画像数 | 可視 30 件完了 | 近傍まで完了 |
| --- | ---: | ---: | ---: |
| 旧 96（初回） | 222 | 430ms | 1668ms |
| 新 24 | 78 | 193ms | 493ms |
| 新 24 | 78 | 192ms | 551ms |
| 旧 96（ウォーム） | 222 | 203ms | 1417ms |

対象数は 64.9% 減。ウォーム時の近傍生成完了は 61.1〜65.2% 短縮。可視範囲の生成時間はほぼ同等で、初回の OS キャッシュの影響を改善効果には数えない。この比較は先読み量を測るもので、アプリ全体の表示時間ではない。PNG 保存・キャッシュ読み込み・動画長の取得・遠方生成・UI 描画・160ms の待機は含まない。実際の長い動画、高解像度動画、大規模実フォルダでの体感効果は未確認。

ベンチマークは、使用する共有 target にある既存の `libvuna_player-*.rlib` を `--extern vuna_player=...`、同じ `debug/deps` を `-L dependency=...` に指定して rustc でビルドできる。macOS の Homebrew 環境では `-L native=/opt/homebrew/lib` も指定する。引数は上記の生成動画ディレクトリ。アプリは起動しない。

## 検証結果と制限

- `cargo fmt --all -- --check`: 成功。
- ベンチマークソースの `rustfmt --check`: 成功。
- Slint アプリ UI のコンパイル: 既存の slint-build rlib を読み取り専用でリンクした検証用プログラムで成功。
- 配置・アニメーションの既存テストと追加テスト: 実ソースを読み込む rustc の単独テストで 50 件成功。
- Focus の追加テスト: 実ソースの Focus とテストを抽出した単独テストで 1 件成功。
- 既存の再生ページ UI テスト 3 件とホイール・設定ドラッグの追加ヘッドレステスト 2 件: 実ソースの Slint テストハーネスを既存 slint/testing rlib とリンクして成功。
- i18n: この worktree の xtask ソースを既存依存とリンクして実行、0 errors / 17 warnings。文言変更はなく、警告は既存カタログの stale と日本語中のコロン。
- 指定ラッパー経由の `clippy --workspace --all-targets -- -D warnings` と `test --workspace --no-fail-fast`: ともに起動不可。共有 target の `debug/.cargo-build-lock` を開く際にサンドボックスが `Operation not permitted (os error 1)` で拒否した。全体の clippy 警告なし・workspace 全テスト成功は未確認。
- ネイティブ UI の起動・ユーザー実プロファイル・実ファイル・起動中アプリへの操作、GitHub Actions の実行、push は行っていない。
