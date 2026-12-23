# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Español](README.es.md) · [Português](README.pt.md) · **日本語** · [简体中文](README.zh.md) · [Українська](README.uk.md) · [Polski](README.pl.md) · [Türkçe](README.tr.md) · [Italiano](README.it.md) · [العربية](README.ar.md)

> 2026 年 12 月 23 日付の[英語版](../../README.md)の翻訳です。内容が異なる場合は英語版が優先されます。

**もう 1 台のコンピューターを目の前に。無料で、直接つながり、ブロックされにくい。**

* **完全無料。** 有料版も時間制限もアカウントもありません。
* **コンピューターからコンピューターへ直接。** 画面、サウンド、ファイル、チャットはエンドツーエンドで暗号化され、どのサーバーも読み取れません。公開サーバーは 2 台のコンピューターが互いを見つける手助けをするか、直接の経路がないときに暗号化されたデータを中継するだけです。
* **ブロックされにくい。** 止められる中央サーバーがありません。直接の通信は偽装され、1 つの経路が塞がれていれば Lumepeer は別の経路を試します。
* **最新のコーデック。** 滑らかで鮮明な映像には AV1 とハードウェア H.265・H.264、クリアな音声には Opus。

![Lumepeer の動作例：接続し、リモートデスクトップで文書、Web ページ、60 FPS のアニメーションを開き、続いてファイル、ターミナル、チャットを使う様子](../media/lumepeer-demo.webp)

実際の録画です（字幕はロシア語）。フル画質の[動画をダウンロード](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4)（1080p、60 FPS、6 MB）。

Lumepeer は、別のコンピューターに接続し、その前に座っているかのように使えるシンプルなリモートデスクトップアプリです。

できること：

* リモートの画面をリアルタイムで表示し、操作する
* ファイルとクリップボードの内容を共有する
* セッション中にサウンドとチャットを使う
* 複数の画面や全画面表示で作業する
* 接続の応答性を保つように画質を自動で調整する
* リモートのコンピューターに人がいなくても、信頼済みのデバイスに接続する
* 長いコードの代わりにリンクや QR コードで接続する
* スリープ中の保存済みコンピューターを、同じネットワークの別のコンピューター経由で起動する
* 自分のネットワークや VPN の中だけで使い、外部のサーバーには一切接続しない
* モニターのないコンピューターに、システムが対応していれば、手元の画面に合う大きさの仮想画面を用意する

相手側が何にアクセスできるかは、常にリモートのコンピューターの前にいる人が決めます。権限はセッション中に変更したり取り消したりできます。

Lumepeer は **Windows、Linux、macOS** で動作します。

## インストール

最新版は [Releases](https://github.com/insigmo/lumepeer/releases/latest) ページからダウンロードできます。

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## コマンドライン

`lumepeer-cli` はアプリと一緒にインストールされ、実行中のアプリとやり取りします：

```sh
# このコンピューターに到達できるか、誰が接続しているか
lumepeer-cli status
# ここに接続するためのリンク、コード、QR コード
lumepeer-cli invite --qr
# 別のコンピューターに接続する
lumepeer-cli connect '<コードまたはリンク>'
# 保存済みのコンピューター
lumepeer-cli peers
# スリープ中のコンピューターを起動する
lumepeer-cli wake <名前>
# すべてのセッションを終了する
lumepeer-cli stop
```

`--json` を付けると、プログラムで読み取れる出力になります。接続の許可、権限、パスワードはウィンドウでのみ扱います。[SKILL.md](../../SKILL.md) は AI エージェント向けのインストールと使い方の説明です。詳細は [ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md) にあります。

macOS ではプログラムはアプリの中にあります。`install.sh` が `/usr/local/bin` にリンクを作成するか、そのためのコマンドを表示します。

## ソースからのビルド

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

Windows のリリースビルドには、PATH 上の `ninja` も必要です（`winget install Ninja-build.Ninja`）。ないと libopus が最適化なしでコンパイルされます（[ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)）。

## プロジェクトを支援する

Lumepeer は誰でも無料で使えます。お役に立っていれば、[GitHub Sponsors](https://github.com/sponsors/insigmo) または [Buy Me a Coffee](https://buymeacoffee.com/insigmo) で開発を支援できます。寄付は任意で、機能が増えることはありません。

## ライセンス

プロプライエタリ、無断転載禁止です。[LICENSE](../../LICENSE) をご覧ください。アプリの利用には使用許諾契約が適用され、アプリについてはプライバシーポリシーに記載されています。どちらも [`legal/`](../../legal/) に英語とロシア語で置かれ、すべてのインストーラーとアプリの「バージョン情報」画面に含まれます。当事者の情報は [`legal/legal.json`](../../legal/legal.json) からビルド時に埋め込まれます（`ci/render-legal.mjs`、[ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)）。サードパーティ製コンポーネントにはそれぞれのライセンスが適用され、その表示はビルドごとに生成されて同じ画面に表示されます。Windows 版には Amyuni Technologies のドライバー USB Mobile Monitor Virtual Display が含まれます。
