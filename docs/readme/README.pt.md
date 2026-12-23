# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Español](README.es.md) · **Português** · [日本語](README.ja.md) · [简体中文](README.zh.md) · [Українська](README.uk.md) · [Polski](README.pl.md) · [Türkçe](README.tr.md) · [Italiano](README.it.md) · [العربية](README.ar.md)

> Tradução da [versão em inglês](../../README.md) de 23 de dezembro de 2026. Em caso de divergência, vale a versão em inglês.

**Seu outro computador, bem na sua frente. Gratuito, direto e difícil de bloquear.**

* **Totalmente gratuito.** Sem versão paga, sem limite de tempo, sem conta.
* **Direto de um computador para o outro.** Tela, som, arquivos e chat têm criptografia de ponta a ponta, e nenhum servidor consegue lê-los. Servidores públicos só ajudam os dois computadores a se encontrar, ou repassam os dados criptografados quando não há caminho direto.
* **Difícil de bloquear.** Não há servidor central para desligar. O tráfego direto é disfarçado e, se uma rota estiver fechada, o Lumepeer tenta outra.
* **Codecs modernos.** AV1, além de H.265 e H.264 por hardware, para uma imagem fluida e nítida, Opus para um som limpo.

![Lumepeer em ação: conexão, abertura de um documento, de uma página e de uma animação a 60 FPS na área de trabalho remota, depois arquivos, terminal e chat](../media/lumepeer-demo.webp)

Gravação real, com legendas em russo. [Baixar o vídeo](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4) em qualidade total (1080p, 60 FPS, 6 MB).

O Lumepeer é um aplicativo simples de área de trabalho remota: conecte-se a outro computador e use-o como se estivesse diante dele.

Com ele você pode:

* ver e controlar uma tela remota em tempo real
* compartilhar arquivos e o conteúdo da área de transferência
* usar som e chat durante uma sessão
* trabalhar com várias telas e em tela cheia
* ajustar a qualidade automaticamente para manter a conexão ágil
* conectar-se a dispositivos confiáveis sem ninguém no computador remoto
* conectar-se com um link ou um código QR em vez de um código longo
* acordar um computador salvo que está em suspensão, por meio de outro na rede dele
* ficar dentro da própria rede ou VPN sem contatar nenhum servidor externo
* dar a um computador sem monitor uma tela virtual do tamanho da sua, onde o sistema dele permitir

A pessoa no computador remoto sempre decide o que o outro lado pode acessar. As permissões podem ser alteradas ou retiradas durante a sessão.

O Lumepeer funciona em **Windows, Linux e macOS**.

## Instalação

Baixe a versão mais recente na página de [Releases](https://github.com/insigmo/lumepeer/releases/latest).

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## Linha de comando

O `lumepeer-cli` é instalado com o aplicativo e fala com o que está em execução:

```sh
# se este computador está acessível e quem está conectado
lumepeer-cli status
# um link, um código e um código QR para se conectar aqui
lumepeer-cli invite --qr
# conectar-se a outro computador
lumepeer-cli connect '<código ou link>'
# os computadores salvos
lumepeer-cli peers
# acordar um que está em suspensão
lumepeer-cli wake <nome>
# encerrar todas as sessões
lumepeer-cli stop
```

Acrescente `--json` para uma saída que um programa consiga ler. Deixar alguém entrar, permissões e senhas continuam na janela. O [SKILL.md](../../SKILL.md) ensina um agente de IA a instalar e usar; os detalhes estão no [ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md).

No macOS o programa fica dentro do aplicativo; o `install.sh` cria um link em `/usr/local/bin` ou mostra o comando que faz isso.

## Compilar a partir do código-fonte

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

No Windows, uma compilação de lançamento também precisa do `ninja` no PATH (`winget install Ninja-build.Ninja`); sem ele, a libopus seria compilada sem otimização ([ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## Apoiar o projeto

O Lumepeer é gratuito para todos. Se ele ajuda você, é possível apoiar o desenvolvimento no [GitHub Sponsors](https://github.com/sponsors/insigmo) ou no [Buy Me a Coffee](https://buymeacoffee.com/insigmo). A doação é voluntária e não desbloqueia nada.

## Licença

Proprietária, todos os direitos reservados: veja [LICENSE](../../LICENSE). O aplicativo é usado conforme o contrato de licença de usuário final e descrito pela política de privacidade; ambos estão em [`legal/`](../../legal/), em inglês e russo, e acompanham cada instalador e a tela “Sobre”. Os dados das partes, de [`legal/legal.json`](../../legal/legal.json), são preenchidos na compilação (`ci/render-legal.mjs`, [ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)). Componentes de terceiros mantêm suas próprias licenças; os avisos são gerados para cada compilação e exibidos no mesmo lugar. A versão para Windows inclui o driver USB Mobile Monitor Virtual Display da Amyuni Technologies.
