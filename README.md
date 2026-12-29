# Lucarne

L'iPhone comme webcam d'un PC Windows. Gratuit, en français.

- `windows/` : appli PC en Rust
- `ios/` : appli iPhone en SwiftUI (iOS 26)
- `PROTOCOL.md` : ce qu'ils se disent

## Installer sur iPhone (AltStore)

Ajouter cette source dans AltStore, puis installer Lucarne (iOS 26) :

```
https://github.com/LeVraiLunatix/lucarne/releases/latest/download/apps.json
```

Nouvelle version : `git tag v0.2.0` puis `git push origin v0.2.0`.

## OBS

`install-camera.ps1` installe aussi un plugin : dans OBS, ajouter la source **Lucarne (iPhone)**. Elle reçoit l’image à la taille et à la cadence de l’iPhone, sans passer par la caméra virtuelle, et se reconnecte seule. L’appli Lucarne doit être ouverte.

`shortcuts.ps1` ajoute Lucarne au Bureau et à la recherche Windows.

## Compiler et installer la caméra (Windows 11)

```powershell
cd windows
cargo build --release --workspace
.\install-camera.ps1
.\target\release\lucarne.exe
```

`install-camera.ps1` demande les droits administrateur une fois ; `-Remove` désinstalle.

## Essayer sans iPhone

```
cd windows
$env:LUCARNE_CODE = "123456"
cargo run
cargo run --release --example fake_iphone -- 123456   # dans un second terminal
```

## Pas encore fait

Micro, flou et fond d'arrière-plan, 4K, photo et enregistrement, préréglages.
