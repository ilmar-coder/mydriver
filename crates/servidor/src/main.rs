//! `mydriver-servidor`: biblioteca de drivers que roda no Raspberry.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use mydriver_comum::{Arch, PedidoBusca};
use mydriver_servidor::config::Config;
use mydriver_servidor::{api, busca, db, fila, ingerir, Ambiente};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Parser)]
#[command(name = "mydriver-servidor", version, about = "MyDriver: biblioteca de drivers de impressora")]
struct Cli {
    /// Arquivo de configuração (padrão: $MYDRIVER_CONFIG, ./mydriver-servidor.toml, /etc/mydriver/servidor.toml)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Cria a configuração com tokens novos e as pastas de dados
    Init {
        /// Pasta de dados (banco, arquivos, entrada)
        #[arg(long, default_value = "/srv/mydriver")]
        dados: PathBuf,
        /// Sobrescrever uma configuração existente
        #[arg(long)]
        forcar: bool,
    },
    /// Sobe a API, o painel web e o processamento da pasta de entrada
    Servir,
    /// Indexa uma pasta ou arquivo agora (sem passar pela fila)
    Ingerir {
        caminho: PathBuf,
        /// Não abrir .zip/.exe/.rar encontrados
        #[arg(long)]
        nao_extrair: bool,
        /// Só colocar na fila do servidor em execução
        #[arg(long)]
        fila: bool,
    },
    /// Procura drivers como o app faria
    Buscar {
        #[arg(long = "hwid")]
        hardware_ids: Vec<String>,
        #[arg(long = "1284")]
        device_id: Option<String>,
        #[arg(long)]
        fabricante: Option<String>,
        #[arg(long)]
        modelo: Option<String>,
        #[arg(long)]
        arch: Option<String>,
    },
    /// Resumo do acervo
    Estatisticas,
    /// Mostra quais ferramentas de extração estão instaladas
    Ferramentas,
    /// Recalcula a assinatura de todos os pacotes a partir dos .cat guardados
    ReavaliarAssinaturas,
    /// Recalcula em quais arquiteturas (64/32 bits) cada pacote tem todos os arquivos
    ReavaliarCompletude,
    /// Lista os pacotes que não instalam em nenhuma arquitetura (faltam arquivos);
    /// com --apagar, remove-os do catálogo (rode `limpar` depois para liberar o disco)
    RemoverIncompletos {
        #[arg(long)]
        apagar: bool,
    },
    /// Apaga arquivos que nenhum pacote usa e restos de extração
    Limpar,
    /// Atualiza este programa para a última versão publicada
    Atualizar {
        /// Só verificar, sem instalar
        #[arg(long)]
        verificar: bool,
    },
}

fn ambiente(cli: &Cli) -> Result<Ambiente> {
    let caminho = Config::localizar(cli.config.as_deref());
    let cfg = Config::carregar(&caminho).with_context(|| "rode `mydriver-servidor init` primeiro".to_string())?;
    Ambiente::novo(cfg)
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tower_http=warn".into()),
        )
        .init();
    let cli = Cli::parse();
    match &cli.cmd {
        Cmd::Init { dados, forcar } => {
            let caminho = Config::localizar(cli.config.as_deref());
            if caminho.exists() && !forcar {
                anyhow::bail!("{} já existe (use --forcar para recriar)", caminho.display());
            }
            let cfg = Config::nova(dados.clone());
            cfg.salvar(&caminho)?;
            let amb = Ambiente::novo(cfg.clone())?;
            db::abrir(&amb.dirs.banco)?;
            println!("Configuração criada em {}", caminho.display());
            println!("Dados em {}", dados.display());
            println!("Token de admin:   {}", cfg.tokens.admin);
            println!("Token de técnico: {}", cfg.tokens.tecnicos[0]);
            println!("Guarde esses tokens: o app usa o de técnico; o painel de envio, o de admin.");
        }
        Cmd::Servir => {
            let amb = Arc::new(ambiente(&cli)?);
            aviso_ferramentas(&amb);
            let conn = db::abrir(&amb.dirs.banco)?;
            fila::iniciar(amb.clone());
            let endereco = amb.cfg.endereco.clone();
            let estado = Arc::new(api::Estado { amb, conn: Mutex::new(conn) });
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(async move {
                let ouvinte = tokio::net::TcpListener::bind(&endereco).await?;
                tracing::info!("MyDriver v{} em http://{endereco}", mydriver_servidor::VERSAO);
                axum::serve(ouvinte, api::rotas(estado)).await?;
                Ok::<_, anyhow::Error>(())
            })?;
        }
        Cmd::Ingerir { caminho, nao_extrair, fila } => {
            let amb = ambiente(&cli)?;
            let caminho = std::fs::canonicalize(caminho)?;
            let mut conn = db::abrir(&amb.dirs.banco)?;
            if *fila {
                let id = db::enfileirar(&conn, &caminho.display().to_string())?;
                println!("Na fila: #{id}");
                return Ok(());
            }
            aviso_ferramentas(&amb);
            let op = ingerir::Opcoes { extrair: !nao_extrair, ingestao_id: None, senhas: db::senhas_conhecidas(&conn)? };
            let rel = ingerir::ingerir(&amb, &mut conn, &caminho, &op, &mut |l: &str| println!("{l}"))?;
            println!("{}", serde_json::to_string_pretty(&rel)?);
        }
        Cmd::Buscar { hardware_ids, device_id, fabricante, modelo, arch } => {
            let amb = ambiente(&cli)?;
            let conn = db::abrir(&amb.dirs.banco)?;
            let pedido = PedidoBusca {
                hardware_ids: hardware_ids.clone(),
                device_id_1284: device_id.clone(),
                fabricante: fabricante.clone(),
                modelo: modelo.clone(),
                arch: arch.as_deref().and_then(Arch::de_str),
                ..Default::default()
            };
            let r = busca::buscar(&conn, &pedido)?;
            if r.candidatos.is_empty() {
                println!("Nenhum driver encontrado.");
            }
            for c in &r.candidatos {
                println!(
                    "{:>3}  {:<45} {:<6} {:<12} {:<10} {:?}  {}",
                    c.pontuacao,
                    c.modelo,
                    c.arch.como_str(),
                    c.versao.as_deref().unwrap_or("-"),
                    c.assinatura.como_str(),
                    c.motivo,
                    &c.pacote_id[..12]
                );
            }
        }
        Cmd::Estatisticas => {
            let amb = ambiente(&cli)?;
            let conn = db::abrir(&amb.dirs.banco)?;
            println!("{}", serde_json::to_string_pretty(&db::estatisticas(&conn)?)?);
        }
        Cmd::ReavaliarAssinaturas => {
            let amb = ambiente(&cli)?;
            let conn = db::abrir(&amb.dirs.banco)?;
            let (total, mudaram) = mydriver_servidor::ingerir::reavaliar_assinaturas(&amb, &conn)?;
            println!("{total} pacote(s) conferido(s), {mudaram} com assinatura corrigida.");
        }
        Cmd::ReavaliarCompletude => {
            let amb = ambiente(&cli)?;
            let conn = db::abrir(&amb.dirs.banco)?;
            let (total, com, sem) = mydriver_servidor::ingerir::reavaliar_completude(&amb, &conn)?;
            println!("{total} pacote(s) conferido(s): {com} instalam em ao menos uma arquitetura, {sem} não instalam em nenhuma.");
        }
        Cmd::RemoverIncompletos { apagar } => {
            let amb = ambiente(&cli)?;
            let conn = db::abrir(&amb.dirs.banco)?;
            let lista: Vec<(String, String, String, i64)> = conn
                .prepare(
                    "SELECT id, fabricante, coalesce(classe,''), tamanho FROM pacote
                     WHERE archs_ok = '' ORDER BY fabricante, id",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<Result<_, _>>()?;
            let bytes: i64 = lista.iter().map(|x| x.3).sum();
            if !apagar {
                for (id, fab, classe, _) in &lista {
                    println!("{}  {fab}  {classe}", &id[..12]);
                }
                println!("{} pacote(s) sem nenhuma arquitetura completa ({} MB). Use --apagar para remover.", lista.len(), bytes / 1_000_000);
            } else {
                for (id, ..) in &lista {
                    db::remover_pacote(&conn, id)?;
                }
                println!("{} pacote(s) removido(s) do catálogo. Rode `limpar` para apagar os arquivos sem uso.", lista.len());
            }
        }
        Cmd::Ferramentas => {
            let f = mydriver_servidor::extrair::Ferramentas::detectar();
            for (nome, achou, para) in f.relatorio() {
                match achou {
                    Some(p) => println!("[ok]       {nome:<12} {}", p.display()),
                    None => println!("[faltando] {nome:<12} {para}"),
                }
            }
            println!("(.zip é aberto sem ferramentas externas)");
        }
        Cmd::Limpar => {
            let amb = ambiente(&cli)?;
            let conn = db::abrir(&amb.dirs.banco)?;
            let orfaos = db::blobs_orfaos(&conn)?;
            let mut bytes = 0u64;
            for sha in &orfaos {
                let p = amb.dirs.blob(sha);
                bytes += p.metadata().map(|m| m.len()).unwrap_or(0);
                let _ = std::fs::remove_file(&p);
                db::remover_blob(&conn, sha)?;
            }
            let _ = std::fs::remove_dir_all(&amb.dirs.trabalho);
            let _ = std::fs::remove_dir_all(&amb.dirs.cache);
            std::fs::create_dir_all(&amb.dirs.trabalho)?;
            std::fs::create_dir_all(&amb.dirs.cache)?;
            let lotes = fila::limpar_lotes_abandonados(&amb.dirs.entrada, fila::LOTE_ABANDONADO);
            println!(
                "{} arquivos sem uso removidos ({} MB), {lotes} envio(s) abandonado(s) apagado(s). Cache e trabalho limpos.",
                orfaos.len(),
                bytes / 1_000_000
            );
        }
        Cmd::Atualizar { verificar } => atualizar(*verificar)?,
    }
    Ok(())
}

fn aviso_ferramentas(amb: &Ambiente) {
    for (nome, achou, para) in amb.ferramentas.relatorio() {
        if achou.is_none() {
            tracing::warn!("{nome} não encontrado: {para}");
        }
    }
}

fn atualizar(so_verificar: bool) -> Result<()> {
    use mydriver_atualizacao as at;
    at::limpar_antigo();
    let Some(r) = at::verificar().map_err(anyhow::Error::msg)? else {
        println!("Já está na última versão ({}).", at::versao_atual());
        return Ok(());
    };
    println!("Nova versão {} (atual {}).\n{}", r.versao, at::versao_atual(), r.notas);
    if so_verificar {
        return Ok(());
    }
    let alvo = at::asset_servidor(&r)
        .ok_or_else(|| anyhow::anyhow!("a versão {} não tem pacote do servidor para esta plataforma", r.versao))?;
    at::atualizar_binario(alvo, &mut |_, _| {}).map_err(anyhow::Error::msg)?;
    println!("Atualizado para {}. Reinicie o serviço: sudo systemctl restart mydriver", r.versao);
    Ok(())
}
