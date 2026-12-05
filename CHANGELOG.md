# Histórico de versões

Formato: [Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/) · versões [SemVer](https://semver.org/lang/pt-BR/).
Anote as mudanças em **Não lançado**; o `scripts/nova-versao.sh` transforma essa seção na versão nova.

## [Não lançado]

## [0.2.8] - 2026-12-04

### Mudado
- Servidor: driver que não tem tudo para instalar em nenhuma arquitetura (faltam .cab, .dll, .cat...) é **recusado no envio** e não entra no catálogo. O painel mostra quantos foram recusados e o log diz quais arquivos faltam; se o envio inteiro for recusado, ele fica como erro e o original é apagado (não vai para falhas/).

## [0.2.7] - 2026-12-04

### Novo
- App do técnico: aba **Aplicativos** no topo, com os instaladores e utilitários de todas as marcas (filtro por marca). O aviso de impressora Wi‑Fi leva direto para ela.
- Servidor: cada pacote guarda em quais arquiteturas (64/32 bits) tem todos os arquivos. Comandos `reavaliar-completude` (recalcula o que já está guardado) e `remover-incompletos` (lista; com `--apagar`, remove os que não instalam em nenhuma).

### Corrigido
- Busca pelo modelo sem a marca ("l3250") agora acha o driver: a 1ª palavra só vale como marca se for uma marca conhecida.
- "Pacote incompleto" só aparece quando falta arquivo para a arquitetura do PC (antes, faltar a parte de 32 bits marcava o pacote de 64 bits como incompleto).

## [0.2.6] - 2026-12-04

### Mudado
- App do técnico: **instalação bem mais rápida**. O driver é só adicionado ao Windows (sem o `pnputil /install`, que testava cada aparelho e podia passar minutos procurando no Windows Update) e depois aplicado direto na impressora USB conectada. Cada etapa mostra quanto tempo levou.
- App do técnico com **visual novo e ícone**: tema claro, cartões para impressoras e drivers, nome do modelo sem quebras, versões repetidas do mesmo driver agrupadas em "Outras versões", "64 bits/32 bits" no lugar de amd64/x86, cartão de andamento com a etapa atual, tempo e barra de progresso.
- App mais leve: o andamento guarda as últimas 400 linhas e o progresso de download não empilha uma linha por arquivo.

### Corrigido
- Servidor: um envio podia entrar duas vezes na fila (o vigia da pasta via o arquivo antes de ele sair da entrada).

## [0.2.5] - 2026-12-03

### Corrigido
- Marcas com vários nomes nos drivers viram uma só no catálogo e na busca: Kodak (Eastman Kodak Company, KODAK, Kodak Alaris), Compaq, Output Tech, UTAX, InfoPrint, AzureWave, Genérico e ZDesigner (Zebra). O servidor recalcula sozinho o que já estava guardado ao subir.

## [0.2.4] - 2026-12-03

### Corrigido
- `.rar` (inclusive RAR5) agora abre com o **unrar** oficial quando instalado: o 7-Zip do Debian vem sem RAR e o unar não abre todo RAR5. Com senha, tenta as senhas conhecidas. O `instalar-servidor-pi.sh` instala o unrar (pacote non-free).

## [0.2.3] - 2026-11-29

### Novo
- App do técnico: campo **IP da impressora** para impressoras de rede/Wi-Fi que não aparecem sozinhas. Ele pergunta o modelo à impressora (IPP e, se não der, SNMP), procura o driver e instala com a porta TCP/IP desse IP. Se ela não disser o modelo, o IP fica valendo para o modelo digitado.
- Envio de drivers: opção **Guardar também o instalador em Aplicativos**, para o instalador completo da marca (driver e configuração de Wi-Fi) ficar disponível no app sem mandar o arquivo duas vezes.

## [0.2.2] - 2026-11-29

### Novo
- **Cancelar**: botão "Cancelar envio" durante o upload pelo painel (o que já tinha chegado é apagado) e "Cancelar" na fila, para item esperando ou em processamento (as ferramentas de extração param na hora e o arquivo enviado é apagado).

## [0.2.1] - 2026-11-29

### Novo
- Compactados **protegidos por senha** (.7z, .rar, .zip cifrados): campo de senha no envio e botão **Tentar de novo** na fila, que devolve o original guardado em falhas/ para a fila com a senha informada. Senhas que funcionam ficam guardadas e são tentadas sozinhas nos próximos envios.

### Corrigido
- O erro agora diz "arquivo protegido por senha" em vez de só "7z saiu com status 2".

## [0.2.0] - 2026-11-29

### Novo
- **Aplicativos por marca**: utilitários (Epson Scan, configuração de impressora de rede, painéis de manutenção) guardados inteiros no servidor. O painel tem a seção Aplicativos para enviar e apagar; marca, nome e versão em branco saem do próprio .exe.
- App do técnico: depois de procurar o driver, mostra os aplicativos da marca da impressora, com "Baixar e abrir" (SHA-256 conferido).

## [0.1.9] - 2026-11-29

### Corrigido
- Catálogo e busca separam o driver por tipo (Impressora, Scanner): o scanner de um modelo não some mais dentro da linha da impressora de mesmo nome.

## [0.1.8] - 2026-11-29

### Novo
- `mydriver-servidor reavaliar-assinaturas`: recalcula a assinatura dos pacotes já guardados (para os indexados antes da correção da 0.1.7).

## [0.1.7] - 2026-11-29

### Novo
- **Catálogo** no painel: lista dos fabricantes da biblioteca e, ao clicar, os modelos de cada um, com o tipo de Windows (64 bits, 32 bits, ARM), o driver mais novo e quantas versões existem.

### Alterado
- A busca do painel mostra uma linha por modelo e versão (antes repetia o modelo para cada entrada do `.inf`), diz o Windows em português (64 bits, 32 bits, ARM) e marca **mais recente** ou **versão anterior** para cada tipo de Windows.
- A assinatura do pacote é a melhor entre os catálogos dele (antes dependia da ordem de leitura e podia mostrar "fabricante" num driver WHQL).
- O log de ingestão conta modelos distintos.

### Alterado
- As Releases trazem só o app para Windows (x64 e x86) e o servidor do Raspberry Pi; saíram o app para macOS e o pacote RPM.

## [0.1.6] - 2026-11-29

### Corrigido
- Autoextraíveis do WinZip (e outros que o 7-Zip enxerga como programa com um compactado dentro) agora são abertos. Testado com o driver Epson L4260.
- Drivers que guardam os arquivos dentro de `.CAB` declarados no `[SourceDisksNames]` (padrão Epson) ficam completos: o pacote leva os `.CAB`.
- Arquivos compactados no padrão da Microsoft (`EPSET64.DL_` no lugar de `EPSET64.DLL`) são reconhecidos.

## [0.1.5] - 2026-11-29

### Corrigido
- Instaladores `.exe` que levam o driver como compactado embutido (comum em Epson e outros fabricantes) agora são abertos: o 7-Zip procura cab/zip/7z escondidos dentro do programa.
- Quando nenhum driver é encontrado, o original não é mais apagado: vai para `falhas/`, com o motivo no log. Se algum instalador dentro de uma pasta não abrir, a pasta também fica guardada em `falhas/`.
- Utilitários `.exe` comuns dentro de pastas de driver não contam mais como falha.

## [0.1.4] - 2026-11-29

### Corrigido
- Envios pelo painel que ficaram pela metade (navegador fechado, queda de rede) são apagados sozinhos depois de 24 horas parados. `mydriver-servidor limpar` também os remove.

## [0.1.3] - 2026-11-29

### Corrigido
- O painel envia arquivos grandes em pedaços de 8 MB, com nova tentativa automática: pelo Cloudflare (download.ilmar.com.br/mydriver) não há mais o limite de 100 MB por arquivo.

## [0.1.2] - 2026-11-29

### Novo
- Acesso fora de casa por `https://download.ilmar.com.br/mydriver` (túnel do Cloudflare que já existe no Pi). No app, um endereço sem `http://` usa HTTPS quando é um domínio e HTTP quando é IP ou rede local.
- O painel web funciona também dentro de um caminho (`/mydriver/`).

## [0.1.1] - 2026-11-28

### Corrigido
- O servidor para Raspberry Pi não abria no Raspberry Pi OS 12 (bookworm): agora é compilado com glibc 2.35. Os binários Linux também passam a rodar em distribuições mais antigas.

## [0.1.0] - 2026-11-28

### Servidor (biblioteca de drivers)
- Ingestão de pastas e de `.zip`, `.rar`, `.7z`, `.cab`, `.msi`, `.exe` autoextraíveis, Inno Setup e InstallShield, inclusive compactado dentro de compactado.
- Leitura dos `.inf` (UTF-16/UTF-8/ANSI): fabricante, modelos, Hardware IDs, versão, arquitetura e arquivos usados pelo driver.
- Guarda só os arquivos que o driver usa, sem duplicar (SHA-256); descarta manuais, utilitários e instaladores.
- Identifica a assinatura do catálogo `.cat` (WHQL da Microsoft ou fabricante).
- Busca por Hardware ID, Device ID IEEE 1284 (impressoras de rede), nome do modelo e driver universal.
- API HTTP com tokens de técnico e de admin, painel web com envio de pastas e fila de processamento.
- Pasta `entrada/` vigiada: o que for copiado para lá é indexado sozinho.

### App do técnico
- Detecta impressoras USB (Windows) e de rede (mDNS/Bonjour, todos os sistemas).
- Baixa o driver conferindo o SHA-256 de cada arquivo e instala no Windows (pnputil + fila de impressão, porta TCP/IP para impressoras de rede).
- Confere a assinatura com o próprio Windows antes de instalar.
- Reparar spooler e página de teste.
- Atualização automática pelas Releases do GitHub.
