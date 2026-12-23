# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · **Español** · [Português](README.pt.md) · [日本語](README.ja.md) · [简体中文](README.zh.md) · [Українська](README.uk.md) · [Polski](README.pl.md) · [Türkçe](README.tr.md) · [Italiano](README.it.md) · [العربية](README.ar.md)

> Traducción de la [versión inglesa](../../README.md) del 23 de diciembre de 2026. Si hay diferencias, prevalece la inglesa.

**Tu otro equipo, justo delante de ti. Gratis, directo y difícil de bloquear.**

* **Totalmente gratis.** Sin versión de pago, sin límites de tiempo, sin cuenta.
* **Directamente de un equipo a otro.** La pantalla, el sonido, los archivos y el chat van cifrados de extremo a extremo y ningún servidor puede leerlos. Los servidores públicos solo ayudan a los dos equipos a encontrarse, o pasan los datos cifrados cuando no hay un camino directo.
* **Difícil de bloquear.** No hay un servidor central que apagar. El tráfico directo va disimulado y, si una ruta está cerrada, Lumepeer prueba otra.
* **Códecs modernos.** AV1, además de H.265 y H.264 por hardware, para una imagen fluida y nítida, Opus para un sonido claro.

![Lumepeer en acción: conexión, apertura de un documento, una página y una animación a 60 FPS en el escritorio remoto, y después archivos, terminal y chat](../media/lumepeer-demo.webp)

Grabación real, con subtítulos en ruso. [Descargar el vídeo](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4) en calidad completa (1080p, 60 FPS, 6 MB).

Lumepeer es una aplicación sencilla de escritorio remoto: te conectas a otro equipo y lo usas como si estuvieras delante.

Permite:

* ver y controlar una pantalla remota en tiempo real
* compartir archivos y el contenido del portapapeles
* usar el sonido y el chat durante una sesión
* trabajar con varias pantallas y a pantalla completa
* ajustar la calidad automáticamente para que la conexión siga respondiendo bien
* conectarse a dispositivos de confianza sin que haya nadie en el equipo remoto
* conectarse con un enlace o un código QR en lugar de un código largo
* despertar un equipo guardado que está en suspensión, a través de otro de su red
* quedarse dentro de la propia red o VPN sin contactar con ningún servidor externo
* dar a un equipo sin monitor una pantalla virtual del tamaño de la suya, donde su sistema lo permita

La persona que está en el equipo remoto decide siempre a qué puede acceder la otra parte. Los permisos se pueden cambiar o retirar durante la sesión.

Lumepeer funciona en **Windows, Linux y macOS**.

## Instalación

Descarga la última versión de la página de [Releases](https://github.com/insigmo/lumepeer/releases/latest).

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## Línea de comandos

`lumepeer-cli` se instala con la aplicación y habla con la que está en marcha:

```sh
# si este equipo es accesible y quién está conectado
lumepeer-cli status
# un enlace, un código y un código QR para conectarse aquí
lumepeer-cli invite --qr
# conectarse a otro equipo
lumepeer-cli connect '<código o enlace>'
# los equipos guardados
lumepeer-cli peers
# despertar uno en suspensión
lumepeer-cli wake <nombre>
# terminar todas las sesiones
lumepeer-cli stop
```

Añade `--json` para obtener una salida que pueda leer un programa. Dejar entrar a alguien, los permisos y las contraseñas siguen siendo cosa de la ventana. [SKILL.md](../../SKILL.md) explica a un agente de IA cómo instalarla y usarla; los detalles están en el [ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md).

En macOS el programa está dentro de la aplicación; `install.sh` crea un enlace en `/usr/local/bin` o muestra la orden que lo hace.

## Compilar desde el código fuente

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

En Windows, una compilación de publicación necesita además `ninja` en el PATH (`winget install Ninja-build.Ninja`); sin él, libopus se compilaría sin optimizar ([ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## Apoyar el proyecto

Lumepeer es gratis para todos. Si te resulta útil, puedes apoyar su desarrollo en [GitHub Sponsors](https://github.com/sponsors/insigmo) o [Buy Me a Coffee](https://buymeacoffee.com/insigmo). La donación es voluntaria y no desbloquea nada.

## Licencia

Propietaria, todos los derechos reservados: consulta [LICENSE](../../LICENSE). La aplicación se usa conforme al acuerdo de licencia de usuario final y la describe la política de privacidad; ambos están en [`legal/`](../../legal/), en inglés y ruso, y acompañan a cada instalador y a la pantalla «Acerca de». Los datos de las partes, de [`legal/legal.json`](../../legal/legal.json), se rellenan al compilar (`ci/render-legal.mjs`, [ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)). Los componentes de terceros conservan sus propias licencias; los avisos se generan para cada compilación y se muestran en el mismo sitio. La versión para Windows incluye el controlador USB Mobile Monitor Virtual Display de Amyuni Technologies.
