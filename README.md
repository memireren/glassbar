# GlassBar

Windows 11 için cam görünümlü, kendi yazdığımız görev çubuğu (dock). Tauri (Rust + WebView2) ile yazıldı. Yönetici izni istemez, Windows dosyalarına dokunmaz.

## Ne yapar

- Ekranın altında, ortada duran cam bir dock çizer. Açık uygulama sayısına göre genişler ve daralır.
- Windows görev çubuğuna sabitlenmiş uygulamaları ve açık pencereleri gösterir.
- Sol tık: pencereye geç, zaten öndeyse küçült. Birden fazla pencere varsa liste açar.
- Orta tık veya Shift + tık: uygulamadan yeni pencere açar.
- Sağ tık (ikon): pencere listesi, yeni pencere, kapat.
- Sağdaki yukarı ok gizli simgeleri (simge alanındaki uygulamaları) listeler. Sol tık uygulamanın kendi tepkisini verir (çoğunda pencereyi açar), çift tık ve sağ tık da uygulamaya iletilir; sağ tık uygulamanın kendi menüsünü açar. Liste ayarlardan "yalnızca simgeler" görünümüne alınabilir.
- Aynı uygulamanın pencereleri tek simgede toplanır; ayarlardan gruplama kapatılırsa her pencere kendi simgesini alır.
- Yer daraldığında önce Claude, sonra CPU / RAM widget'ı kendiliğinden gizlenir; yer açılınca geri gelir.
- Birden fazla ekran varsa dock'un hangi ekranda duracağı ayarlardan seçilir.
- "Diğer ekranlarda da göster" açılırsa öbür ekranlara da bir dock gelir; uygulama simgeleri yalnızca seçilen ekranda durur.
- Uygulamalar dock'a sığmayınca son ikonun sağında "…" düğmesi belirir; sığmayanlar yukarı açılan listede durur.
- Sağ tık (dock'un boş yeri): kısa menü (Görev Yöneticisi, masaüstünü göster, GlassBar ayarları, kapat). Ayarlar ayrı bir pencerede açılır.
- Arka plan uygulamaları listesi ayarlardan "yalnızca simgeler" görünümüne alınabilir.

### Özelleştirme

Ayarlar penceresi üstte sekmelere ayrılır:

| Sekme | Neler var |
| --- | --- |
| Görünüm | Tema, vurgu rengi, dock boyutu (küçük / normal / büyük), konum (sol / orta / sağ), köşe yuvarlaklığı |
| Cam | Canlı cam, kalitesi (hafif / dengeli / yüksek), bulanıklık, renk yoğunluğu |
| Dock | Sabitlenmiş uygulamalar, ara / görev görünümü / hızlı ayarlar / zil düğmeleri, arka plan uygulamaları |
| Widget'lar | Claude, CPU / RAM, pil, saat biçimi, saniye ve tarih |
| Windows | Görev çubuğu modu, pencerelere yer ayırma, Windows ile başlatma |
| Hakkında | Sürüm, güncelleme denetimi, görünümü sıfırlama, kapatma |

Görünüm seçeneklerinin listesi ve varsayılanları `ui/options.js` içindedir. Yeni bir seçenek eklemek için oraya bir satır, `ui/settings.html` içine bir kontrol ve `ui/app.js` içindeki `applyOptions` fonksiyonuna uygulayan kodu eklemek yeterlidir; arka uçta değişiklik gerekmez.
- Sağ tarafta Claude kullanımı, CPU / RAM, pil, ağ, ses, hızlı ayarlar, bildirim merkezi ve saat var. Ses simgesinin üzerinde fare tekerleği sesi değiştirir, sağ tık sessize alır.
- **Canlı cam:** dock, arkasındaki pencereyi ya da duvar kağıdını camın içinden gösterir; kenarlarda görüntüyü mercek gibi büker.
- Ekranı kaplayan pencere dock'un üst çizgisinde biter (ayarlardan kapatılabilir; o zaman pencereler tüm ekranı kullanır ve dock üstlerinde durur).
- Windows ile birlikte başlar (ayarlardan kapatılabilir).
- Yeni sürüm çıkınca dock'ta mavi bir ok belirir; tıklayınca indirme sayfası açılır.
- Tam ekran oyun veya video açılınca kendini gizler.
- Uygulama simgesine sağ tıklayınca uygulamanın kendi girdileri de gelir: görevleri (Chrome'da "Yeni gizli pencere"), kendi listeleri ve son kullanılan dosyaları. Windows'un o uygulama için tuttuğu atlama listesinden okunur.
- Sabitlenenler Windows görev çubuğundaki sırayla gelir; mağaza paketli uygulamalar (Claude, WhatsApp...) da dahildir.
- Bir pencere dikkat istediğinde (Windows'ta görev çubuğu düğmesinin yanıp sönmesi) simgesi turuncu vurgulanır; programın simgesine koyduğu rozet (Outlook zarfı, Teams sayısı) ve pencere başlığındaki okunmamış sayısı ("(3) WhatsApp") simgenin üstünde görünür. Rozetler, GlassBar'dan sonra başlatılan programlardan gelir.

### Claude kullanımı

Kutucuk, bu bilgisayardaki Claude Code oturum kayıtlarını (`%USERPROFILE%\.claude\projects`) toplayarak son 5 saatte ve son 7 günde harcanan token sayısını gösterir. Tıklayınca model dökümü açılır.

- Claude giriş bilgisini okumaz ve internete bağlanmaz. Anthropic, giriş bilgisinin başka araçlarda kullanılmasına izin vermiyor.
- Bu yüzden plan limitinin yüzdesini gösteremez ve yalnızca bu bilgisayarda yapılan işi sayar. 5 saatlik oturum, yerel kayıtlardan yapılan bir tahmindir.
- Üstteki toplamlara önbellek okumaları dahil değildir (ham toplamın %95'inden fazlasını oluştururlar); panelde ayrıca gösterilir.

## Kurulum (Windows)

1. Windows makinede [Releases](https://github.com/memireren/glassbar/releases) sayfasını aç (GitHub'a giriş yapmış olman gerekir, repo gizli) ve en son sürümdeki `GlassBar_x.y.z_x64-setup.exe` dosyasını indirip çalıştır.
2. İmzasız olduğu için SmartScreen uyarı verir: **Ek bilgi → Yine de çalıştır**.
3. Kurulum yalnızca senin kullanıcına yapılır (`%LOCALAPPDATA%\GlassBar`).

Kurmadan denemek için aynı sayfadaki `GlassBar-portable.exe` tek başına da çalışır.

Yeni sürüm kurarken eskisini kaldırmana gerek yok. Kurulum dosyası bilgisayarda GlassBar'ı bulursa güncelleme olarak davranır: soru sormaz, yalnızca bir ilerleme çubuğu gösterir, ayarlarını korur ve dock'u yeniden başlatır. (0.2.2 ve sonraki kurulum dosyaları böyle çalışır.)

## Geri alma

GlassBar iki şeyi değiştirir, ikisi de geri alınır:

1. Windows görev çubuğunun "otomatik gizle" ayarını açar (eski değeri kaydeder).
2. Çalıştığı sürece görev çubuğu penceresini gizler.

Eski hale dönmenin yolları:

| Durum | Ne yapmalı |
| --- | --- |
| Normal kapatma | Dock'a sağ tık → **GlassBar'ı kapat**. Görev çubuğu eski ayarıyla geri gelir. |
| Uygulama çöktü ya da Görev Yöneticisi'nden kapatıldı | Bir şey yapmana gerek yok: arka planda bekleyen küçük bir bekçi süreç (`glassbar.exe --watch`) dock'un kapandığını görür ve görev çubuğunu geri getirir. |
| Bekçi de çalışmadıysa, görev çubuğu yok | Başlat menüsünde **GlassBar - Restore Windows Taskbar** kısayolunu çalıştır (Windows tuşu → "restore" yaz). |
| Kısayol da yoksa | `Win + R` → `"%LOCALAPPDATA%\GlassBar\glassbar.exe" --restore` |
| Hiçbiri olmadı | `Ctrl + Shift + Esc` → Görev Yöneticisi → **Windows Gezgini** → Yeniden başlat. Sonra Ayarlar → Kişiselleştirme → Görev çubuğu → "Görev çubuğunu otomatik gizle" kutusunu kapat. |
| Tamamen kaldırma | Ayarlar → Uygulamalar → GlassBar → Kaldır. Kaldırıcı önce görev çubuğunu geri getirir. |

## Sorun olursa

Günlük dosyası: `%APPDATA%\com.glassbar.dock\glassbar.log`. Bir şey çalışmazsa bu dosyanın içeriği nedenini gösterir.

## Bilinen sınırlar

- **Ekran görüntüleri:** canlı cam, kendi görüntüsünü yakalamamak için dock'u ekran yakalamadan gizler. PrtSc ya da Win+Shift+S tuşlarına basıldığında ve Ekran Alıntısı Aracı, ShareX gibi bir araç öndeyken bu gizleme geçici olarak kaldırılır, yani dock ekran görüntüsünde çıkar (cam o sırada son görüntüsünde durur). Başka yollarla başlatılan kayıtlarda (OBS, Teams ekran paylaşımı) dock görünmez; görünmesi için "Canlı cam"ı kapat.
- Canlı cam, ekranda bir şey hareket ettiği sürece biraz işlemci kullanır; ekran durgunken hiç çalışmaz. Windows 11 gerektirir; başlatılamazsa cam duvar kağıdına döner.
- "Tamamen gizli" modda Windows'un bildirim alanı simgelerine (saat yanındaki küçük simgeler) ulaşılamaz. "Kenarda çıksın" modunda fare ekranın altına gelince Windows görev çubuğu çıkar.
- Öbür ekranlardaki dock'larda uygulama simgeleri ve canlı cam yoktur (cam orada duvar kağıdını kullanır).
- Yönetici olarak çalışan pencereleri küçültemeyebilir (yönetici izni olmadığı için).
- Sabitlenmiş uygulamaların sırası Windows'takiyle birebir aynı olmayabilir.

## Katkıda bulunma

Repoda yazma yetkisi olan herkes kodu değiştirebilir ve yeni sürüm çıkarabilir. Aşağıdaki bölümler bunun için gereken her şeyi anlatır.

### Projeyi çalıştırma

**Windows'ta (en kolayı, doğrudan deneyebilirsin):** [Rust](https://rustup.rs), Node.js ve "Desktop development with C++" seçeneğiyle Visual Studio Build Tools gerekir.

```bash
npm install
```

```bash
npx tauri dev
```

`tauri dev` dock'u doğrudan çalıştırır ve dosya değiştikçe yeniden yükler. Çalışırken Windows görev çubuğunu gizler; kapatınca geri getirir. Bir şey ters giderse "Geri alma" bölümüne bak.

**macOS'ta:** uygulama çalıştırılamaz, yalnızca Windows için çapraz derlenir.

```bash
npm install
```

```bash
npm run build:win
```

Gerekenler: Rust (`x86_64-pc-windows-msvc` hedefi), `cargo-xwin`, Homebrew `llvm`, `lld`, `makensis`. Derlemeden önce `PATH` içine `~/.cargo/bin`, `/opt/homebrew/opt/llvm/bin` ve `/opt/homebrew/opt/lld/bin` eklenmeli; ayrıca `LC_ALL=en_US.UTF-8` ayarlı olmalı (yoksa `makensis` çöker).

**Yalnızca arayüz:** `ui/index.html` dosyasını yerel bir sunucudan açınca dock tarayıcıda sahte verilerle çalışır. Görünüm ve animasyon işleri için Windows gerekmez.

```bash
python3 -m http.server 4173 --directory ui
```

### Değişiklik gönderme

- Küçük işler doğrudan `main` dalına gönderilebilir. Büyük ya da riskli değişiklikler için ayrı dal açıp pull request ile birleştirmek daha güvenlidir.
- `main` dalına göndermek sürüm çıkarmaz. Sürüm yalnızca etiket gönderilince çıkar (aşağıda).
- Görev çubuğunu geri getiren yollar (`glassbar.exe --restore`, `src-tauri/windows/hooks.nsh`, `taskbar_state.json`) bozulmamalı. Bunlara dokunan bir değişiklikten sonra kurulum, kaldırma ve çökme durumlarını elle dene.

### Yeni sürüm yayınlama

Kurulum dosyasını GitHub, gerçek bir Windows makinesinde derler (`.github/workflows/release.yml`). Yaklaşık 10 dakika sürer.

1. `src-tauri/Cargo.toml` içindeki `version` değerini artır (sürümün tek kaynağı burasıdır).
2. Değişiklikleri commit'le ve `main` dalına gönder.
3. Aynı sürümle etiket at ve gönder:

```bash
git tag v0.3.0
```

```bash
git push origin v0.3.0
```

Derleme bitince kurulum dosyası [Releases](https://github.com/memireren/glassbar/releases) sayfasında olur. Etiket ile `Cargo.toml` sürümü uyuşmazsa derleme durur. İlerlemeyi [Actions](https://github.com/memireren/glassbar/actions) sekmesinden izleyebilirsin.

Sürüm yayınlamadan sadece derlemek için: Actions → Release → **Run workflow**. Dosyalar o çalıştırmanın altına eklenir.

### Dock'taki "yeni sürüm" bildirimi nasıl çalışır

```
etiket gönderilir ──> GitHub derler ──> Releases'e kurulum dosyası konur
                                              │
                          publish-version.sh çalıştırılır
                                              │
                                  gist'teki sürüm numarası güncellenir
                                              │
        kurulu GlassBar gist'i okur ──> kendi sürümünden yeniyse mavi ok gösterir
```

- Repo gizli olduğu için uygulama GitHub'a "en son sürüm ne?" diye soramaz. Bunun yerine herkese açık ama liste dışı bir gist'teki tek dosyayı okur: `glassbar-latest.json`, içeriği yalnızca `{"version": "0.2.1"}`.
- Kurulu uygulama bu dosyayı açılıştan 15 saniye sonra ve ardından 4 saatte bir okur (`ui/app.js` içinde `checkUpdate`). Dosyadaki sürüm kendi sürümünden büyükse dock'ta mavi ok belirir.
- Oka tıklamak tarayıcıda Releases sayfasını açar. Repo gizli olduğu için indirmek isteyen kişinin GitHub'a giriş yapmış ve repoya erişimi olması gerekir. Uygulama kendini otomatik güncellemez.
- Gist'i güncellemek 4. adımdır ve derleme bittikten sonra yapılmalıdır; önce yapılırsa kullanıcılara henüz var olmayan bir kurulum dosyası duyurulur:

```bash
./scripts/publish-version.sh
```

- **Bu betiği şimdilik yalnızca `memireren` çalıştırabilir.** Gist onun hesabına aittir ve gist'lere ortak çalışan eklenemez. Başka biri sürüm çıkarırsa kurulum dosyası Releases'te olur, ama dock'taki bildirim `memireren` betiği çalıştırana kadar belirmez.
- GitHub gist dosyalarını 5 dakikaya kadar önbellekte tutar, bildirim o kadar gecikebilir.

### Dosyalar

| Dosya | İçerik |
| --- | --- |
| `ui/` | Dock arayüzü (HTML, CSS, JS) |
| `src-tauri/src/dock.rs` | Pencere, tıklanabilir bölge, komutlar, arka plan iş parçacıkları |
| `src-tauri/src/winlist.rs` | Açık pencereler ve sabitlenmiş uygulamalar |
| `src-tauri/src/taskbar.rs` | Windows görev çubuğunu gizleme ve geri getirme |
| `src-tauri/src/guard.rs` | Tek kopya denetimi, "kapat" sinyali ve çökme bekçisi |
| `src-tauri/src/backdrop.rs` | Canlı cam için ekranın dock arkasındaki bölümünü yakalar |
| `ui/glass.js` | Camı çizen WebGL shader (bulanıklık, kenar bükülmesi, parlama) |
| `ui/options.js` | Görünüm seçenekleri ve varsayılanları (dock ve ayarlar penceresi ortak kullanır) |
| `ui/settings.html`, `ui/settings.js` | Ayarlar penceresi |
| `src-tauri/src/tray_host.rs` | Gerçek simge alanı simgelerini alır ve tıklamaları uygulamalara iletir |
| `src-tauri/src/tray.rs` | Simge alanı için yedek liste (kayıt defterinden) |
| `src-tauri/src/wallpaper.rs` | Canlı yakalama yokken kullanılan bulanık duvar kağıdı |
| `src-tauri/src/claude.rs` | Claude Code token sayacı |
| `scripts/publish-version.sh` | Güncelleme bildirimi için sürüm numarasını yayınlar |
| `src-tauri/src/icons.rs` | Uygulama ikonları |
| `src-tauri/windows/hooks.nsh` | Kurulum ve kaldırma adımları |
