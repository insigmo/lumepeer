# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Español](README.es.md) · [Português](README.pt.md) · [日本語](README.ja.md) · [简体中文](README.zh.md) · [Українська](README.uk.md) · [Polski](README.pl.md) · **Türkçe** · [Italiano](README.it.md) · [العربية](README.ar.md)

> [İngilizce sürümün](../../README.md) 23 Aralık 2026 tarihli çevirisidir. Farklılık olursa İngilizce sürüm geçerlidir.

**Diğer bilgisayarınız, tam karşınızda. Ücretsiz, doğrudan ve engellenmesi zor.**

* **Tamamen ücretsiz.** Ücretli sürüm yok, süre sınırı yok, hesap yok.
* **Bilgisayardan bilgisayara doğrudan.** Ekran, ses, dosyalar ve sohbet uçtan uca şifrelenir ve hiçbir sunucu bunları okuyamaz. Genel sunucular yalnızca iki bilgisayarın birbirini bulmasına yardım eder ya da doğrudan yol yoksa şifreli verileri aktarır.
* **Engellenmesi zor.** Kapatılabilecek merkezi bir sunucu yok. Doğrudan trafik gizlenir ve bir yol kapalıysa Lumepeer başka birini dener.
* **Modern kodekler.** Akıcı ve net görüntü için AV1 ile donanımsal H.265 ve H.264, temiz ses için Opus.

![Lumepeer iş başında: bağlanma, uzak masaüstünde bir belge, bir sayfa ve 60 FPS animasyon açma, ardından dosyalar, terminal ve sohbet](../media/lumepeer-demo.webp)

Gerçek kayıt, altyazılar Rusça. [Videoyu indirin](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4), tam kalite (1080p, 60 FPS, 6 MB).

Lumepeer basit bir uzak masaüstü uygulamasıdır: başka bir bilgisayara bağlanır ve onu başındaymışsınız gibi kullanırsınız.

Şunları yapabilirsiniz:

* uzak bir ekranı gerçek zamanlı olarak görmek ve denetlemek
* dosyaları ve pano içeriğini paylaşmak
* oturum sırasında ses ve sohbet kullanmak
* birden çok ekranla ve tam ekranda çalışmak
* bağlantının hızlı tepki vermesi için kaliteyi otomatik ayarlamak
* uzak bilgisayarın başında kimse yokken güvenilir cihazlara bağlanmak
* uzun bir kod yerine bir bağlantı veya QR kodu ile bağlanmak
* uyuyan kayıtlı bir bilgisayarı, ağındaki başka bir bilgisayar üzerinden uyandırmak
* kendi ağınızda veya VPN'inizde kalıp hiçbir dış sunucuya bağlanmamak
* monitörü olmayan bir bilgisayara, sistemi izin veriyorsa, ekranınızın boyutunda sanal bir ekran vermek

Karşı tarafın neye erişebileceğine her zaman uzak bilgisayarın başındaki kişi karar verir. İzinler oturum sırasında değiştirilebilir veya geri alınabilir.

Lumepeer **Windows, Linux ve macOS** üzerinde çalışır.

## Kurulum

En son sürümü [Releases](https://github.com/insigmo/lumepeer/releases/latest) sayfasından indirin.

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## Komut satırı

`lumepeer-cli` uygulamayla birlikte kurulur ve çalışan uygulamayla konuşur:

```sh
# bu bilgisayara ulaşılabiliyor mu, kim bağlı
lumepeer-cli status
# buraya bağlanmak için bağlantı, kod ve QR kodu
lumepeer-cli invite --qr
# başka bir bilgisayara bağlan
lumepeer-cli connect '<kod veya bağlantı>'
# kayıtlı bilgisayarlar
lumepeer-cli peers
# uyuyan bir bilgisayarı uyandır
lumepeer-cli wake <ad>
# tüm oturumları bitir
lumepeer-cli stop
```

Bir programın okuyabileceği çıktı için `--json` ekleyin. Birini içeri almak, izinler ve parolalar pencerede kalır. [SKILL.md](../../SKILL.md) bir yapay zekâ aracısına kurulumu ve kullanımı anlatır; ayrıntılar [ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md) içindedir.

macOS’ta program uygulamanın içindedir; `install.sh` onu `/usr/local/bin` içine bağlar ya da bunu yapan komutu yazdırır.

## Kaynaktan derleme

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

Windows’ta yayın derlemesi için PATH içinde `ninja` da gerekir (`winget install Ninja-build.Ninja`); o olmadan libopus iyileştirilmeden derlenir ([ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## Projeyi destekleyin

Lumepeer herkes için ücretsizdir. İşinize yarıyorsa geliştirilmesini [GitHub Sponsors](https://github.com/sponsors/insigmo) veya [Buy Me a Coffee](https://buymeacoffee.com/insigmo) üzerinden destekleyebilirsiniz. Bağış gönüllüdür ve hiçbir özelliğin kilidini açmaz.

## Lisans

Tescilli yazılım, tüm hakları saklıdır: [LICENSE](../../LICENSE) dosyasına bakın. Uygulama son kullanıcı lisans sözleşmesine göre kullanılır ve gizlilik politikasında açıklanır; ikisi de [`legal/`](../../legal/) içinde İngilizce ve Rusça olarak bulunur, her yükleyiciyle ve uygulamanın “Hakkında” ekranıyla birlikte gelir. Tarafların bilgileri derleme sırasında [`legal/legal.json`](../../legal/legal.json) dosyasından alınır (`ci/render-legal.mjs`, [ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)). Üçüncü taraf bileşenler kendi lisanslarını korur; bildirimler her derleme için oluşturulur ve aynı yerde gösterilir. Windows sürümü, Amyuni Technologies şirketinin USB Mobile Monitor Virtual Display sürücüsünü içerir.
