# MyDriver

Sua biblioteca própria de drivers de impressora. Na casa do cliente você abre o app, ele detecta a impressora, pergunta ao **seu servidor** (no Raspberry) qual é o driver certo, baixa conferindo cada arquivo e instala.

```
 ┌──────────── RASPBERRY (mydriver-servidor) ────────────┐
 │  entrada/ ◄── você copia pastas, .zip, .rar, .exe     │
 │     │                                                 │
 │     ▼  abre instaladores, lê os .inf, guarda só o     │
 │        que o driver usa, sem duplicar (SHA-256)       │
 │  SQLite (modelos, Hardware IDs) + arquivos/           │
 │     │                                                 │
 │  API HTTP + painel web  ◄─────────── token ───────────┼──┐
 └───────────────────────────────────────────────────────┘  │
                                                            │
 ┌──────────── PC DO CLIENTE (MyDriver.exe) ───────────┐    │
 │ detecta USB (Hardware ID) e rede (mDNS/Bonjour) ────┼────┘
 │ baixa, confere SHA-256 + assinatura, instala        │
 └─────────────────────────────────────────────────────┘
```

## Estrutura

| Pasta | O quê |
|---|---|
| `crates/servidor` | `mydriver-servidor`: ingestão, banco, busca, API e painel web |
| `crates/app` | `mydriver`: app do técnico (egui), Windows x64/x86, macOS, Linux |
| `crates/comum` | Tipos e regras que app e servidor precisam calcular igual |
| `crates/atualizacao` | Atualização automática pelas Releases do GitHub |
| `scripts/` | Instalação no Pi, nova versão, empacotamento macOS |

## Servidor no Raspberry Pi

No Pi (Raspberry Pi OS **64 bits**):

```bash
curl -fsSLO https://raw.githubusercontent.com/ilmar-coder/mydriver/main/scripts/instalar-servidor-pi.sh
```

```bash
sudo bash instalar-servidor-pi.sh --dados /mnt/hd/mydriver
```

Use `--dados` apontando para um HD/SSD externo: o banco e os drivers ficam lá. O script mostra o **token de admin** (para o painel) e o **token de técnico** (para o app). Os dois também ficam em `/etc/mydriver/servidor.toml`.

Painel: `http://IP-DO-PI:8640`

### Colocando o acervo (os seus ~70 GB)

O servidor abre tudo sozinho: pastas já descompactadas, `.zip`, `.rar`, `.7z`, `.cab`, `.msi`, `.exe` (autoextraíveis, Inno Setup, InstallShield), até compactado dentro de compactado. Ele **nunca executa** os `.exe`, só os desempacota. Guarda apenas os arquivos listados no `.inf` de cada driver (`[SourceDisksFiles]` + catálogo `.cat`) e descarta manuais, utilitários, imagens e instaladores.

**Volumes grandes: copie direto para a entrada.** Use um nome começando com ponto e renomeie no fim, para o servidor não começar com a cópia pela metade:

```bash
rsync -a --chmod=Dg+rwx,Fg+rw --progress /caminho/drivers/ pi@IP-DO-PI:/mnt/hd/mydriver/entrada/.Acervo/
```

```bash
ssh pi@IP-DO-PI mv /mnt/hd/mydriver/entrada/.Acervo /mnt/hd/mydriver/entrada/Acervo
```

O progresso aparece no painel, em **Fila de processamento**. O que for indexado com sucesso é apagado da entrada; o que falhar vai para `falhas/`. Para guardar o original em `processados/` em vez de apagar, use `apagar_original = false` na configuração.

**Poucos arquivos:** pelo painel web, em **Enviar drivers** (pasta ou arquivos).

**Sem fila, direto no terminal:**

```bash
sudo -u mydriver MYDRIVER_CONFIG=/etc/mydriver/servidor.toml mydriver-servidor ingerir /mnt/pendrive/drivers
```

### Comandos úteis

```bash
mydriver-servidor estatisticas          # resumo do acervo
mydriver-servidor buscar --modelo "HP DeskJet 2700" --arch amd64
mydriver-servidor buscar --hwid 'USBPRINT\HPDeskJet_27009F3C'
mydriver-servidor ferramentas           # quais extratores estão instalados
mydriver-servidor limpar                # apaga arquivos órfãos e caches
sudo mydriver-servidor atualizar && sudo systemctl restart mydriver
```

### Configuração (`/etc/mydriver/servidor.toml`)

```toml
dados = "/mnt/hd/mydriver"
endereco = "0.0.0.0:8640"
classes = ["Printer", "Image"]   # Image = scanners
apagar_original = true
limite_extracao_gb = 100         # espaço máximo da extração de um envio
profundidade_maxima = 5          # compactado dentro de compactado
[tokens]
admin = "..."
tecnicos = ["...", "..."]        # um por técnico/app; remova para revogar
```

## Como a busca escolhe o driver

| Confiança | Como |
|---|---|
| 100 | Hardware ID exato (USB: `USBPRINT\...`, rede: `WSDPRINT\...`) |
| 90 | ID montado a partir do Device ID 1284 que a impressora de rede anuncia |
| 70 | Mesmo modelo pelo nome (normalizado: sem "series", "PCL 6", fabricante...) |
| 50 | Compatible ID |
| 40–55 | Nome parecido (os números do modelo precisam ser iguais: L3150 nunca casa com L3160) |
| 30 | Driver universal do fabricante (HP UPD, Canon Generic...) |

Assinatura WHQL soma +5, assinatura do fabricante +3, pacote incompleto −10. A arquitetura do Windows do cliente (x64/x86/ARM64) é filtrada.

Quando não acha nada, o app registra o pedido no servidor (`/api/v1/nao-encontrados`): é a sua lista do que falta no acervo.

## App do técnico

Baixe na [última versão](https://github.com/ilmar-coder/mydriver/releases/latest):

- **Windows:** `MyDriver-windows-x64.exe` ou `MyDriver-windows-x86.exe`. Arquivo único, sem instalar; pede administrador ao abrir.
- **macOS:** `MyDriver-macos-universal.zip` (Apple Silicon e Intel). Fora do Windows o app procura e baixa o driver; a instalação automática é só no Windows.
- **Linux:** `sudo dnf install ./mydriver-*.x86_64.rpm`

Na primeira vez, informe em **Configurações** o endereço do servidor e o token de técnico:

- de qualquer lugar: `download.ilmar.com.br/mydriver` (HTTPS pelo túnel do Cloudflare; o site repassa `/mydriver/*` para a porta 8640 do Pi)
- na rede de casa: `192.168.0.69:8640`

No Windows o app confere a assinatura com o próprio sistema (`Get-AuthenticodeSignature`), roda `pnputil /add-driver ... /install`, registra o driver de impressão e, para impressora de rede, cria a porta TCP/IP e a fila. Ele também tem **Reparar spooler** e **Página de teste**.

## Versões e atualização automática

- A versão fica em **um lugar só**: `version` no `Cargo.toml` da raiz.
- Anote as mudanças em `## [Não lançado]` no `CHANGELOG.md`.
- Para lançar:

  ```bash
  scripts/nova-versao.sh 0.2.0 --push
  ```

  O script ajusta a versão, fecha o changelog, faz commit, cria a tag `v0.2.0` e envia. O GitHub Actions compila tudo, publica a Release com as notas do changelog e o SHA-256 de cada arquivo.
- O app consulta a Release ao abrir. Havendo versão nova, mostra a faixa **Atualizar agora**: baixa, confere o SHA-256, troca o executável (no Windows, o `.exe`; no macOS, o `MyDriver.app`) e reabre. Instalado por RPM, ele mostra o comando `dnf`.
- O servidor se atualiza com `sudo mydriver-servidor atualizar` (ou rodando o script de instalação de novo).

## Desenvolvimento

```bash
cargo test -p mydriver-comum -p mydriver-atualizacao -p mydriver-servidor
```

```bash
cargo run -p mydriver
```

```bash
cargo run -p mydriver-servidor -- --config dev.toml init --dados ./dados-dev
```

```bash
cargo run -p mydriver-servidor -- --config dev.toml servir
```

Para extrair `.rar`/`.exe` localmente no Mac: `brew install sevenzip unar innoextract unshield`. O `.zip` não precisa de nada.
