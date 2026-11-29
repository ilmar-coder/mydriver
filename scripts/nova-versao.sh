#!/usr/bin/env bash
# Prepara uma versão nova: ajusta o número em todo o projeto, fecha a seção
# "Não lançado" do CHANGELOG, faz commit e cria a tag. O push da tag dispara
# o CI, que publica a Release; os apps instalados veem e se atualizam.
#
# Uso: scripts/nova-versao.sh 0.2.0 [--push]
set -euo pipefail
cd "$(dirname "$0")/.."
NOVA="${1:-}"
[[ "$NOVA" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "uso: $0 X.Y.Z [--push]"; exit 1; }
ATUAL=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
[ "$NOVA" != "$ATUAL" ] || { echo "já está em $ATUAL"; exit 1; }
git diff --quiet && git diff --cached --quiet || { echo "há alterações não commitadas"; exit 1; }
grep -q '^## \[Não lançado\]' CHANGELOG.md || { echo "CHANGELOG.md sem seção [Não lançado]"; exit 1; }
if [ -z "$(awk '/^## \[Não lançado\]/{f=1;next} /^## \[/{exit} f && NF' CHANGELOG.md)" ]; then
  echo "A seção [Não lançado] do CHANGELOG.md está vazia: descreva o que mudou antes."; exit 1
fi

HOJE=$(date +%Y-%m-%d)
# só a primeira ocorrência: a versão do [workspace.package]
perl -0pi -e "s/^version = \"\Q$ATUAL\E\"/version = \"$NOVA\"/m" Cargo.toml
perl -pi -e "s/assemblyIdentity version=\"[0-9.]+\"/assemblyIdentity version=\"$NOVA.0\"/" packaging/windows/mydriver.manifest
perl -pi -e "s/^## \[Não lançado\]\$/## [Não lançado]\n\n## [$NOVA] - $HOJE/" CHANGELOG.md
cargo check --workspace --quiet
git add -A
git commit -m "Versão $NOVA"
git tag -a "v$NOVA" -m "Versão $NOVA"
echo "Versão $NOVA criada (tag v$NOVA)."
if [ "${2:-}" = "--push" ]; then
  git push && git push origin "v$NOVA"
  echo "Enviado. Acompanhe o build em https://github.com/ilmar-coder/mydriver/actions"
else
  echo "Para publicar: git push && git push origin v$NOVA"
fi
