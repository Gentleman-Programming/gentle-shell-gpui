# Desktop theme compatibility / Compatibilidad de temas

## Contract

Native desktop themes use independent schema, palette and scene API versions.
Unversioned files are v1. Pi remains a separate input format. Keep v1
derivation and the JS kit compatible; do not repurpose tokens or make new
roles mandatory. See [the theme guide](../crates/app/themes/GUIDE.md) and
[the native schema](../crates/app/themes/theme-schema-v1.json).

Pure normalization belongs to `gentle_core::theme_contract`. The app retains
GPUI resources, file watching, contrast and rendering. The existing CI matrix
runs Rust tests on Windows, macOS and Linux. The committed design-token board
continues to protect built-in palette swatches. The tests also compare shipped
legacy examples against explicitly versioned files and exercise failed reloads.

This is a first compatibility boundary, not a complete visual guarantee.
Before declaring visual compatibility complete, add platform-specific
component screenshot baselines (including themes with media), frozen
third-party scene fixtures and a public extension API once the extension
system exists. Do not claim that those checks are already implemented.

## Contrato

Los temas nativos tienen versiones independientes para el formato, la paleta
y la API de escenas. Los archivos sin versión se interpretan como v1; Pi
conserva su propio formato. Los tokens nuevos deben ser opcionales. Si un
tema activo se guarda temporalmente con JSON inválido, la aplicación conserva
la última versión válida mientras exista el archivo.

Las pruebas existentes de CI se ejecutan en Windows, macOS y Linux. Las
pruebas nuevas comprueban los temas heredados, la resolución de tokens, las
versiones y la recarga. Quedan pendientes las capturas visuales por plataforma
y la API pública de extensiones.
