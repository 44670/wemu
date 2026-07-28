<div align="center">

# wemu

**Un emulador experimental HLE de Win32 de 32 bits para juegos clásicos de Windows.**

[![Rust](https://img.shields.io/badge/Rust-2021-orange.svg)](https://www.rust-lang.org/)
[![Targets](https://img.shields.io/badge/targets-iOS%20%7C%20iPadOS%20%7C%20Linux-blue.svg)](#building)
[![Status](https://img.shields.io/badge/status-experimental-yellow.svg)](#status)

</div>

## Pruébalo Ahora

Juega en tu navegador en **[wemu.dev](https://wemu.dev)**.

El frontend web es compatible con navegadores de escritorio y Safari móvil, incluyendo **iOS y iPadOS**. Abre el sitio, elige un archivo ZIP compatible y ejecútalo sin instalar una aplicación nativa.

## Acerca de

wemu es un emulador de la API de Win32 de alto nivel enfocado en juegos antiguos de Windows de 32 bits. Carga ejecutables PE directamente, mapea la memoria del invitado en el espacio de direcciones del host e implementa el subconjunto práctico de x86, USER/GDI, Kernel32, WinMM, DirectDraw y APIs de tiempo de ejecución necesarias para juegos reales.

El proyecto no es un reemplazo de Wine. Es un entorno de ejecución de compatibilidad compacto con salida headless determinista, juego en vivo mediante SDL2 y un frontend de navegador para juegos montados en ZIP. Los frontends en vivo funcionan a través de un planificador basado en rendimientos (yield) y presentan las superficies del cliente invitado a través de un ABI de presentación de snapshot/dirty-rect.

## Estado

wemu se encuentra en desarrollo activo. Es útil para probar juegos clásicos de Windows de 32 bits en el navegador, en iOS/iPadOS o a través del frontend de SDL2, pero aún no es un emulador de Windows de propósito general.

Prioridades actuales:

1. Mejorar la compatibilidad para más juegos antiguos de Windows.
2. Hacer que el juego en vivo sea más fluido en el navegador, iOS/iPadOS y SDL2.
3. Mantener estables el planificador `wemu_run`, la ruta VFS asíncrona y la presentación de snapshots en el navegador, Node wasm, SDL2 y ejecuciones headless.
4. Mejorar el comportamiento de la UI de Win32, incluyendo mensajes, temporizadores, diálogos, menús y controles.
5. Mejorar la corrección del renderizado de GDI y DirectDraw.

Limitaciones actuales:

- La compatibilidad de los juegos aún está incompleta; se espera la falta de instrucciones x86 o APIs de Win32.
- La salida de sonido aún no ha sido implementada.

No objetivos por ahora:

- Controladores de Kernel
- Aplicaciones de Windows de 16 bits

## Capturas de Pantalla

| Rich4 | Solitaire | WineMine |
| --- | --- | --- |
| ![Rich4](assets/rich4.png) | ![Solitaire](assets/sol.png) | ![WineMine](assets/mine.png) |

| Caesar 3 | Road Rash | Rats |
| --- | --- | --- |
| ![Caesar 3](assets/caesar3.png) | ![Road Rash](assets/roadrash.png) | ![Rats](assets/rats.png) |

## Optimizado para WASM

wemu está diseñado para ejecutar juegos antiguos de Windows de 32 bits de manera eficiente en WebAssembly, teniendo al navegador como un objetivo de primera clase.

Diferentes proyectos eligen diferentes capas de compatibilidad:

- [v86](https://github.com/copy/v86) emula una PC x86 y el hardware en el navegador.
- [BoxedWine](https://github.com/danoon2/Boxedwine) ejecuta Wine de 32 bits y emula el kernel de Linux y la CPU.
- wemu omite el SO invitado, el kernel y las capas de hardware, e implementa las APIs de Win32 que necesitan los juegos antiguos directamente en Rust y WASM.

Esto intercambia la compatibilidad amplia del sistema por un entorno de ejecución más pequeño y una ruta más corta desde el código del juego Win32 hasta los gráficos del navegador, incluyendo navegadores de escritorio y Safari móvil en iOS/iPadOS.

- HLE nativo de Win32 para llamadas comunes de Kernel32, USER, GDI, WinMM, DirectDraw, CRT y COM.
- Las llamadas de GDI y DirectDraw se ejecutan como código HLE en el lado del host, evitando una pila completa de gráficos de Windows invitados para rutas comunes de juegos 2D.
- Memoria de invitado estilo Fastmem: las direcciones del invitado son utilizables directamente dentro de un rango de direcciones reservado del host o wasm.
- Sin SoftMMU en la ruta de memoria crítica. Las cargas y almacenamientos normales del invitado evitan la asignación de tablas de páginas por acceso, lo que elimina una gran fuente de sobrecarga del emulador.
- La planificación de `wemu_run` basada en rendimientos permite que el navegador gestione E/S de VFS asíncronas, esperas estacionadas, tiempos de espera y detenciones del invitado sin bloquear el bucle de eventos.
- La presentación de snapshots exporta metadatos de HWND, superficies de cliente invitados, rectángulos sucios y lectura de RGBA; el navegador y SDL2 se encargan de la presentación de la ventana del host.
- Un entorno de ejecución compacto de Rust y wasm en lugar de empaquetar un entorno completo de Wine.

## Características

- Carga de PE de 32 bits con resolución de importaciones y rutas de unidades montadas.
- Intérprete de CPU i386 para el subconjunto de espacio de usuario necesario para los juegos objetivo.
- Cobertura HLE de USER/GDI, Kernel32, WinMM, DirectDraw, CRT y COM para rutas comunes de juegos.
- Planificador en vivo basado en rendimientos para E/S asíncronas, esperas estacionadas, tiempos de espera y detenciones del invitado.
- Política de VFS/ruta del invitado propiedad de Rust con montajes nativos, archivos ZIP virtuales, solicitudes de archivos asíncronas de navegador/Node y comportamiento de superposición escribible.
- Presentación de superficies de cliente invitados basada en snapshots para navegador y SDL2.
- Frontend en vivo de SDL2, frontend de navegador y ejecutor de Node wasm.

## Construcción

Instala una cadena de herramientas de Rust reciente. Las compilaciones de SDL2 también requieren que las librerías de desarrollo de SDL2 estén instaladas en el host.

```bash
cargo build
cargo build --release
cargo build --release --features sdl2
```

Construye el artefacto wasm:

```bash
cargo build --release --target wasm32-unknown-unknown
```

En el checkout de desarrollo, que contiene el árbol `web/` publicado por separado, este comando de conveniencia también copia el artefacto en el frontend:

```bash
./build-wasm-release.sh
```

La instantánea de código fuente pública intencionalmente no contiene `web/`; el frontend alojado se publica independientemente.

## Ejecución

La CLI nativa no tiene subcomandos. Monta directorios del host como unidades del invitado y pasa una ruta de ejecutable del invitado en `--cmdline`.

```bash
cargo run --release --features sdl2 -- \
  --mount C:=/path/to/game \
  --cmdline 'C:\GAME.EXE' \
  --frontend sdl2
```

La CLI nativa también puede montar un archivo ZIP de juego estilo navegador directamente. El contenido del ZIP se expone bajo `C:\mnt`, coincidiendo con el frontend web. Si el archivo tiene exactamente un `.exe`, se puede omitir `--cmdline`; de lo contrario, pasa la ruta del ejecutable del invitado que se muestra en el mensaje de error.

```bash

cargo run --release -- \
  --zip /path/to/game.zip
```

## Frontend Web

El árbol `web/` es parte del despliegue del frontend separado y está intencionalmente ausente de la instantánea de código fuente pública. En un checkout de desarrollo que lo contenga, construye wasm primero:

```bash
./build-wasm-release.sh
```

Luego sirve el directorio `web/` con cualquier servidor HTTP estático:

```bash
python3 -m http.server --directory web 8000
```

Abre:

```text
http://127.0.0.1:8000/
```

El frontend del navegador carga `./wemu.wasm` desde `web/`, soporta el montaje virtual de ZIP para archivos de juegos y gestiona las solicitudes de VFS asíncronas emitidas por Rust desde el almacenamiento de JavaScript.

## Ejecutor Node Wasm

El ejecutor de Node pone a prueba la API de wasm sin un navegador. Utiliza el mismo contrato de rendimiento de `wemu_run` y el flujo de solicitudes de VFS asíncronas que el frontend del navegador:

```bash
node tools/wemu-node.mjs \
  --wasm target/wasm32-unknown-unknown/release/wemu.wasm \
  --exe /path/to/game/GAME.EXE \
  --guest-exe 'C:\GAME.EXE' \
  --mount C=/path/to/game \
  --max-insns 1000000 \
  --screenshot tmp/wasm-game.png
```

Utiliza esto para regresiones de wasm antes de depurar el comportamiento del DOM del navegador.

## Política de Capturas de Pantalla

Las capturas de pantalla de los arneses headless, wasm y SDL2 utilizan superficies de cliente invitados, no el cromo de Win32 dibujado por Rust. La superficie seleccionada es determinista: prefiere una ventana de nivel superior propiedad de DirectDraw, luego la ventana de nivel superior enfocada, y finalmente la superficie de cliente de nivel superior visible más grande. Si aún no existe ninguna superficie de cliente, la solicitud de captura de pantalla falla en lugar de utilizar un fallback de framebuffer bruto del backend.

## Pruebas

Verificaciones rápidas:

```bash
cargo check
cargo test
python3 tools/verify_hle_abi.py
cargo check --features sdl2
cargo check --release --target wasm32-unknown-unknown
node --check tools/wemu-node.mjs
```

El checkout de desarrollo con el árbol de frontend separado también ejecuta:

```bash
./build-wasm-release.sh
node --check web/wemu.js
```

## Reportes de Compatibilidad

Los reportes útiles incluyen:

- Título del juego, versión e idioma
- Línea de comandos exacta
- SO del host y objetivo de construcción (build target)
- Captura de pantalla o repetición corta
- Última razón de detención impresa y recuento de instrucciones
- Reporte de HLE faltante, reporte de error o salida de consola

Mantén los reportes enfocados en el comportamiento reutilizable de Win32. Evita trucos específicos del juego al describir o corregir problemas de compatibilidad.

## Créditos

wemu hace referencia a varios proyectos de código abierto e interfaces públicas para validar el comportamiento de Win32 y la semántica de las instrucciones x86:

- [Cabeceras de MinGW-w64](https://www.mingw-w64.org/) para prototipos de la API de Win32, constantes y detalles del ABI.
- [Wine](https://www.winehq.org/) para el comportamiento de la API de Win32 e investigación de compatibilidad.
- [FEX](https://github.com/FEX-Emu/FEX) para el comportamiento de instrucciones x86 y referencias de implementación de emuladores.
- [tiny386](https://github.com/hchunhui/tiny386) para aprender y validar el comportamiento de las instrucciones 386.

## Legal

wemu no incluye juegos, datos de juegos con derechos de autor, archivos del sistema de Windows ni DLLs de tiempo de ejecución. Utiliza únicamente software y medios que tengas permiso legal para ejecutar.

Windows es una marca comercial de Microsoft Corporation. wemu no está afiliado, respaldado ni patrocinado por Microsoft.
