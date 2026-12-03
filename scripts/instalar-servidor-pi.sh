#!/usr/bin/env bash
# Instala (ou atualiza) o servidor MyDriver no Raspberry Pi (Raspberry Pi OS 64 bits).
#
#   curl -fsSLO https://raw.githubusercontent.com/ilmar-coder/mydriver/main/scripts/instalar-servidor-pi.sh
#   sudo bash instalar-servidor-pi.sh [--dados /mnt/hd/mydriver] [--porta 8640] [--compilar]
#
# Baixa o binário da última Release (conferindo o SHA-256 publicado pelo GitHub),
# instala as ferramentas de extração, cria o usuário "mydriver", a configuração
# com tokens novos e o serviço systemd. Rodar de novo só atualiza o programa.
set -euo pipefail
REPO=ilmar-coder/mydriver
DADOS=/srv/mydriver
PORTA=8640
COMPILAR=0
while [ $# -gt 0 ]; do
  case "$1" in
    --dados) DADOS="$2"; shift 2 ;;
    --porta) PORTA="$2"; shift 2 ;;
    --compilar) COMPILAR=1; shift ;;
    *) echo "opção desconhecida: $1"; exit 1 ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "rode com sudo"; exit 1; }

echo "==> Ferramentas de extração (7-Zip, unar, innoextract, unshield, bsdtar)"
apt-get update -qq
apt-get install -y -qq 7zip >/dev/null 2>&1 || apt-get install -y -qq p7zip-full >/dev/null
apt-get install -y -qq unar innoextract unshield libarchive-tools curl python3 >/dev/null
# .rar: o 7-Zip do Debian vem sem RAR; o unrar oficial fica no non-free
apt-get install -y -qq unrar >/dev/null 2>&1 || echo "aviso: unrar não instalado (habilite non-free no apt para abrir .rar)"

BIN=/usr/local/bin/mydriver-servidor
if [ "$COMPILAR" = 1 ]; then
  echo "==> Compilando do código-fonte (demora ~15 min num Pi 4)"
  apt-get install -y -qq git build-essential >/dev/null
  SUDO_HOME=$(getent passwd "${SUDO_USER:-root}" | cut -d: -f6)
  sudo -u "${SUDO_USER:-root}" bash -lc '
    command -v cargo >/dev/null || curl -fsSL https://sh.rustup.rs | sh -s -- -y
    . "$HOME/.cargo/env"
    [ -d "$HOME/mydriver" ] || git clone https://github.com/'"$REPO"'.git "$HOME/mydriver"
    cd "$HOME/mydriver" && git pull --ff-only && cargo build --release -p mydriver-servidor'
  install -m 755 "$SUDO_HOME/mydriver/target/release/mydriver-servidor" "$BIN"
else
  case "$(uname -m)" in
    aarch64) ASSET=mydriver-servidor-linux-arm64 ;;
    x86_64) ASSET=mydriver-servidor-linux-x86_64 ;;
    *) echo "Arquitetura $(uname -m) sem binário pronto: use --compilar (ou instale o Raspberry Pi OS 64 bits)"; exit 1 ;;
  esac
  echo "==> Baixando $ASSET da última versão"
  INFO=$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest")
  read -r URL SHA VERSAO < <(python3 -c '
import json,sys
r=json.load(sys.stdin); a=[x for x in r["assets"] if x["name"]==sys.argv[1]][0]
print(a["browser_download_url"], (a.get("digest") or "sha256:").split(":",1)[1], r["tag_name"])' "$ASSET" <<<"$INFO")
  [ -n "$SHA" ] || { echo "a Release não informa SHA-256; abortando"; exit 1; }
  TMP=$(mktemp); curl -fsSL "$URL" -o "$TMP"
  echo "$SHA  $TMP" | sha256sum -c --quiet || { echo "SHA-256 não confere; abortando"; rm -f "$TMP"; exit 1; }
  install -m 755 "$TMP" "$BIN"; rm -f "$TMP"
  echo "    $VERSAO instalada em $BIN"
fi

echo "==> Usuário, pastas e configuração"
id mydriver >/dev/null 2>&1 || useradd --system --home "$DADOS" --shell /usr/sbin/nologin mydriver
mkdir -p "$DADOS" /etc/mydriver
if [ ! -f /etc/mydriver/servidor.toml ]; then
  MYDRIVER_CONFIG=/etc/mydriver/servidor.toml "$BIN" init --dados "$DADOS"
  sed -i "s/0.0.0.0:8640/0.0.0.0:$PORTA/" /etc/mydriver/servidor.toml
  NOVO=1
fi
chown -R mydriver:mydriver "$DADOS"
# o seu usuário (ex.: pi) pode copiar para a entrada
mkdir -p "$DADOS/entrada"; chmod 2775 "$DADOS/entrada"
[ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ] && usermod -aG mydriver "$SUDO_USER"
chown root:mydriver /etc/mydriver/servidor.toml; chmod 640 /etc/mydriver/servidor.toml

cat > /etc/systemd/system/mydriver.service <<UNIT
[Unit]
Description=MyDriver - biblioteca de drivers de impressora
After=network-online.target
Wants=network-online.target

[Service]
User=mydriver
Group=mydriver
Environment=MYDRIVER_CONFIG=/etc/mydriver/servidor.toml
ExecStart=$BIN servir
Restart=on-failure
RestartSec=5
Nice=10
IOSchedulingClass=idle
NoNewPrivileges=true
ProtectSystem=full
PrivateTmp=true

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --now mydriver
systemctl restart mydriver

IP=$(hostname -I | awk '{print $1}')
echo
echo "Pronto. Painel: http://$IP:$PORTA"
echo "Para colocar drivers: copie pastas/arquivos para $DADOS/entrada/ (rsync, SMB) ou use o painel."
[ "${NOVO:-0}" = 1 ] && echo "Os tokens acima também estão em /etc/mydriver/servidor.toml."
echo "Atualizar depois: sudo bash $0   (ou: sudo $BIN atualizar && sudo systemctl restart mydriver)"
