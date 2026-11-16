# GlassBar

Windows 11 için cam görünümlü, kendi yazdığımız görev çubuğu (dock). Tauri (Rust + WebView2) ile yazıldı. Yönetici izni istemez, Windows dosyalarına dokunmaz.

## Ne yapar

- Ekranın altında, ortada duran cam bir dock çizer. Açık uygulama sayısına göre genişler ve daralır.
- Windows görev çubuğuna sabitlenmiş uygulamaları ve açık pencereleri gösterir.
- Sol tık: pencereye geç, zaten öndeyse küçült. Birden fazla pencere varsa liste açar.
- Orta tık veya Shift + tık: uygulamadan yeni pencere açar.
- Sağ tık (ikon): pencere listesi, yeni pencere, kapat.
- Sağ tık (dock'un boş yeri): tema, görev çubuğu modu, Windows ile başlat, kapat.
- Sağ tarafta CPU / RAM, pil, hızlı ayarlar ve saat var.
- Tam ekran oyun veya video açılınca kendini gizler.

## Kurulum (Windows)

1. Windows makinede [Releases](https://github.com/memireren/glassbar/releases) sayfasını aç (GitHub'a giriş yapmış olman gerekir, repo gizli) ve en son sürümdeki `GlassBar_x.y.z_x64-setup.exe` dosyasını indirip çalıştır.
2. İmzasız olduğu için SmartScreen uyarı verir: **Ek bilgi → Yine de çalıştır**.
3. Kurulum yalnızca senin kullanıcına yapılır (`%LOCALAPPDATA%\GlassBar`).

Kurmadan denemek için aynı sayfadaki `GlassBar-portable.exe` tek başına da çalışır.

Yeni sürüm kurarken eskisini kaldırmana gerek yok: kurulum dosyası çalışan dock'u kapatır, görev çubuğunu geri getirir ve üzerine kurar.

## Geri alma

GlassBar iki şeyi değiştirir, ikisi de geri alınır:

1. Windows görev çubuğunun "otomatik gizle" ayarını açar (eski değeri kaydeder).
2. Çalıştığı sürece görev çubuğu penceresini gizler.

Eski hale dönmenin yolları:

| Durum | Ne yapmalı |
| --- | --- |
| Normal kapatma | Dock'a sağ tık → **GlassBar'ı kapat**. Görev çubuğu eski ayarıyla geri gelir. |
| Uygulama çöktü, görev çubuğu yok | Başlat menüsünde **GlassBar - Restore Windows Taskbar** kısayolunu çalıştır (Windows tuşu → "restore" yaz). |
| Kısayol da yoksa | `Win + R` → `"%LOCALAPPDATA%\GlassBar\glassbar.exe" --restore` |
| Hiçbiri olmadı | `Ctrl + Shift + Esc` → Görev Yöneticisi → **Windows Gezgini** → Yeniden başlat. Sonra Ayarlar → Kişiselleştirme → Görev çubuğu → "Görev çubuğunu otomatik gizle" kutusunu kapat. |
| Tamamen kaldırma | Ayarlar → Uygulamalar → GlassBar → Kaldır. Kaldırıcı önce görev çubuğunu geri getirir. |

## Sorun olursa

Günlük dosyası: `%APPDATA%\com.glassbar.dock\glassbar.log`. Bir şey çalışmazsa bu dosyanın içeriği nedenini gösterir.

## Bilinen sınırlar (v0.1)

- Cam efekti duvar kağıdını bulanıklaştırır. Dock'un arkasına sürüklenen bir pencere camın içinden görünmez. Dock kendi şeridini ayırdığı için normalde arkasında zaten duvar kağıdı olur.
- "Tamamen gizli" modda Windows'un bildirim alanı simgelerine (saat yanındaki küçük simgeler) ulaşılamaz. "Kenarda çıksın" modunda fare ekranın altına gelince Windows görev çubuğu çıkar.
- Dock yalnızca ana ekranda görünür.
- Yönetici olarak çalışan pencereleri küçültemeyebilir (yönetici izni olmadığı için).
- Sabitlenmiş uygulamaların sırası Windows'takiyle birebir aynı olmayabilir.

## Geliştirme

Proje macOS'ta Windows için çapraz derlenir.

```bash
npm install
```

```bash
npm run build:win
```

Gerekenler: Rust (`x86_64-pc-windows-msvc` hedefi), `cargo-xwin`, Homebrew `llvm`, `lld`, `makensis`. Derlemeden önce `PATH` içine `~/.cargo/bin`, `/opt/homebrew/opt/llvm/bin` ve `/opt/homebrew/opt/lld/bin` eklenmeli.

### Yeni sürüm yayınlama

Kurulum dosyasını GitHub, gerçek bir Windows makinesinde derler (`.github/workflows/release.yml`).

1. `src-tauri/Cargo.toml` içindeki `version` değerini artır (sürümün tek kaynağı burasıdır).
2. Değişiklikleri commit'le ve `main` dalına gönder.
3. Aynı sürümle etiket at ve gönder:

```bash
git tag v0.2.0
```

```bash
git push origin v0.2.0
```

Birkaç dakika sonra kurulum dosyası Releases sayfasında olur. Etiket ile `Cargo.toml` sürümü uyuşmazsa derleme durur.

Sürüm yayınlamadan sadece derlemek için: Actions → Release → **Run workflow**. Dosyalar o çalıştırmanın altına eklenir.

### Arayüz önizlemesi

Arayüzü tarayıcıda sahte verilerle görmek için `ui/index.html` dosyasını yerel bir sunucudan aç (`python3 -m http.server --directory ui`).

| Dosya | İçerik |
| --- | --- |
| `ui/` | Dock arayüzü (HTML, CSS, JS) |
| `src-tauri/src/dock.rs` | Pencere, tıklanabilir bölge, komutlar, arka plan iş parçacıkları |
| `src-tauri/src/winlist.rs` | Açık pencereler ve sabitlenmiş uygulamalar |
| `src-tauri/src/taskbar.rs` | Windows görev çubuğunu gizleme ve geri getirme |
| `src-tauri/src/wallpaper.rs` | Cam efekti için bulanık duvar kağıdı |
| `src-tauri/src/icons.rs` | Uygulama ikonları |
| `src-tauri/windows/hooks.nsh` | Kurulum ve kaldırma adımları |
