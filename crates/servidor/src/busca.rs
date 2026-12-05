//! Escolhe os melhores drivers para a impressora que o cliente detectou.
//!
//! Ordem de confiança (igual à lógica do Windows, mais heurísticas de nome):
//! Hardware ID exato > ID derivado do Device ID 1284 > nome exato >
//! Compatible ID > nome parecido > driver universal do fabricante.
//! Empates: assinatura WHQL, pacote completo e versão mais nova.

use anyhow::Result;
use mydriver_comum::{
    chave_hwid, grupos_digitos, nome_compacto, normalizar_fabricante, Arch, Assinatura, Candidato,
    DeviceId1284, Motivo, PedidoBusca, RespostaBusca,
};
use rusqlite::{params_from_iter, Connection};
use std::collections::{HashMap, HashSet};

struct Achado {
    modelo_id: i64,
    motivo: Motivo,
    pontos: u32,
    hardware_id: Option<String>,
}

fn marcadores(n: usize) -> String {
    vec!["?"; n].join(",")
}

pub fn buscar(conn: &Connection, pedido: &PedidoBusca) -> Result<RespostaBusca> {
    let d1284 = pedido.device_id_1284.as_deref().map(DeviceId1284::parse).unwrap_or_default();
    let mut achados: Vec<Achado> = Vec::new();

    // ---- 1. Hardware IDs / Compatible IDs informados
    let hw: HashSet<String> = pedido.hardware_ids.iter().map(|s| chave_hwid(s)).filter(|s| !s.is_empty()).collect();
    let mut compat: HashSet<String> =
        pedido.compatible_ids.iter().map(|s| chave_hwid(s)).filter(|s| !s.is_empty()).collect();
    if let Some(cid) = &d1284.cid {
        compat.insert(cid.trim().to_ascii_uppercase());
        compat.insert(format!("1284_CID_{}", cid.trim().to_ascii_uppercase()));
    }
    let todas: Vec<&String> = hw.iter().chain(compat.iter()).collect();
    if !todas.is_empty() {
        let sql = format!("SELECT modelo_id, valor, chave, tipo FROM hwid WHERE chave IN ({})", marcadores(todas.len()));
        let mut st = conn.prepare(&sql)?;
        let linhas = st.query_map(params_from_iter(todas.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
        })?;
        for l in linhas {
            let (mid, valor, chave, tipo) = l?;
            let motivo = if tipo == 0 && hw.contains(&chave) { Motivo::HardwareId } else { Motivo::CompatibleId };
            achados.push(Achado { modelo_id: mid, motivo, pontos: motivo.pontos(), hardware_id: Some(valor) });
        }
    }

    // ---- 2. ID derivado do Device ID 1284 (rede, mDNS, SNMP)
    if let Some(prefixo) = d1284.prefixo_hwid() {
        if prefixo.len() >= 8 {
            let p6: String = prefixo.chars().take(6).collect();
            let dig_req = grupos_digitos(&prefixo);
            let mut st = conn.prepare("SELECT modelo_id, valor, chave, sem_crc FROM hwid WHERE prefixo=?1 AND tipo=0")?;
            let linhas = st.query_map([&p6], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
            })?;
            for l in linhas {
                let (mid, valor, chave, sem) = l?;
                let casa = [chave.as_str(), sem.as_str()].iter().any(|k| {
                    k.len() >= 8 && prefixo.starts_with(k) && grupos_digitos(k) == dig_req_prefix(&dig_req, &prefixo, k)
                });
                if casa {
                    let m = Motivo::HardwareIdDerivado;
                    achados.push(Achado { modelo_id: mid, motivo: m, pontos: m.pontos(), hardware_id: Some(valor) });
                }
            }
        }
    }

    // ---- 3. Nome do modelo
    let fabricante = pedido
        .fabricante
        .clone()
        .or_else(|| d1284.fabricante.clone())
        .map(|f| normalizar_fabricante(&f))
        .filter(|f| !f.is_empty())
        .or_else(|| {
            // Modelo digitado: a 1ª palavra só vale como marca se for uma marca
            // conhecida ("epson l3250"); "l3250" sozinho busca pelo número.
            let p = pedido.modelo.as_deref()?.split_whitespace().next()?;
            let f = normalizar_fabricante(p);
            marca_conhecida(conn, &f).then_some(f)
        });
    let modelo_txt = pedido.modelo.clone().or_else(|| d1284.modelo.clone());
    let compacto = modelo_txt.as_deref().map(nome_compacto).unwrap_or_default();
    if !compacto.is_empty() {
        let digitos = grupos_digitos(&compacto);
        let linhas: Vec<(i64, String)> = match (&fabricante, digitos.iter().max_by_key(|d| d.len())) {
            (Some(f), _) => {
                let mut st = conn.prepare("SELECT id, nome_norm FROM modelo WHERE fabricante_canon=?1")?;
                let v = st.query_map([f], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
                v
            }
            (None, Some(d)) => {
                let mut st = conn.prepare("SELECT id, nome_norm FROM modelo WHERE nome_norm LIKE ?1")?;
                let v = st.query_map([format!("%{d}%")], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
                v
            }
            _ => vec![],
        };
        for (mid, nome_norm) in linhas {
            if nome_norm == compacto {
                let m = Motivo::NomeExato;
                achados.push(Achado { modelo_id: mid, motivo: m, pontos: m.pontos(), hardware_id: None });
            } else if !digitos.is_empty() && grupos_digitos(&nome_norm) == digitos {
                let sim = strsim::jaro_winkler(&nome_norm, &compacto);
                if sim >= 0.90 {
                    let m = Motivo::NomeParecido;
                    let extra = ((sim - 0.90) * 150.0).round() as u32; // até +15
                    achados.push(Achado { modelo_id: mid, motivo: m, pontos: m.pontos() + extra, hardware_id: None });
                }
            }
        }
    }

    // ---- 4. Universal do fabricante, se nada bom apareceu
    if let Some(f) = &fabricante {
        if !achados.iter().any(|a| a.pontos >= Motivo::NomeExato.pontos()) {
            let mut st = conn.prepare("SELECT id FROM modelo WHERE fabricante_canon=?1 AND universal=1")?;
            let ids: Vec<i64> = st.query_map([f], |r| r.get(0))?.collect::<Result<_, _>>()?;
            for mid in ids {
                let m = Motivo::Universal;
                achados.push(Achado { modelo_id: mid, motivo: m, pontos: m.pontos(), hardware_id: None });
            }
        }
    }

    // ---- 5. Detalhes, filtro de arquitetura, bônus e ordenação
    let mut melhor_por_modelo: HashMap<i64, Achado> = HashMap::new();
    for a in achados {
        match melhor_por_modelo.get(&a.modelo_id) {
            Some(b) if b.pontos >= a.pontos => {}
            _ => {
                melhor_por_modelo.insert(a.modelo_id, a);
            }
        }
    }
    let mut candidatos = carregar(conn, melhor_por_modelo, pedido.arch)?;

    candidatos.sort_by(|a, b| {
        b.pontuacao
            .cmp(&a.pontuacao)
            .then_with(|| b.data.cmp(&a.data))
            .then_with(|| comparar_versao(b.versao.as_deref(), a.versao.as_deref()))
    });
    // um candidato por pacote (o melhor modelo dele)
    let mut vistos = HashSet::new();
    candidatos.retain(|c| vistos.insert(c.pacote_id.clone()));
    candidatos.truncate(pedido.limite.unwrap_or(10).clamp(1, 100));

    Ok(RespostaBusca { candidatos, fabricante_detectado: fabricante, modelo_detectado: modelo_txt })
}

fn marca_conhecida(conn: &Connection, canon: &str) -> bool {
    !canon.is_empty()
        && conn
            .query_row("SELECT 1 FROM modelo WHERE fabricante_canon=?1 LIMIT 1", [canon], |_| Ok(()))
            .is_ok()
}

/// Dígitos do pedido que cabem no tamanho da chave (o Windows trunca o ID).
fn dig_req_prefix(_todos: &[String], prefixo: &str, chave: &str) -> Vec<String> {
    grupos_digitos(&prefixo[..chave.len().min(prefixo.len())])
}

fn comparar_versao(a: Option<&str>, b: Option<&str>) -> std::cmp::Ordering {
    let partes = |s: Option<&str>| -> Vec<u64> {
        s.unwrap_or("").split('.').map(|p| p.trim().parse().unwrap_or(0)).collect()
    };
    partes(a).cmp(&partes(b))
}

fn carregar(conn: &Connection, achados: HashMap<i64, Achado>, arch: Option<Arch>) -> Result<Vec<Candidato>> {
    if achados.is_empty() {
        return Ok(vec![]);
    }
    let ids: Vec<i64> = achados.keys().copied().collect();
    let mut out = Vec::new();
    for bloco in ids.chunks(500) {
        let sql = format!(
            "SELECT m.id, m.pacote_id, m.nome, m.fabricante, m.arch, m.secao, i.caminho, p.classe, p.versao,
                    p.data, p.assinatura, p.assinante, p.completo, p.tamanho, p.archs_ok
             FROM modelo m JOIN pacote p ON p.id=m.pacote_id JOIN inf i ON i.id=m.inf_id
             WHERE m.id IN ({})",
            marcadores(bloco.len())
        );
        let mut st = conn.prepare(&sql)?;
        let linhas = st.query_map(params_from_iter(bloco.iter()), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, bool>(12)?,
                r.get::<_, i64>(13)?,
                r.get::<_, Option<String>>(14)?,
            ))
        })?;
        for l in linhas {
            let (mid, pacote_id, nome, fab, arch_s, secao, inf, classe, versao, data, ass, assinante, completo, tam, archs_ok) = l?;
            let a_modelo = Arch::de_str(&arch_s).unwrap_or(Arch::X86);
            if arch.is_some_and(|a| a != a_modelo) {
                continue;
            }
            // Completo para a arquitetura deste modelo (pacotes antigos: o geral).
            let completo = match &archs_ok {
                Some(v) => v.split(',').any(|x| x == a_modelo.como_str()),
                None => completo,
            };
            let achado = &achados[&mid];
            let assinatura = Assinatura::de_str(&ass);
            let mut pontos = achado.pontos;
            pontos += match assinatura {
                Assinatura::Whql => 5,
                Assinatura::Fabricante => 3,
                _ => 0,
            };
            if !completo {
                pontos = pontos.saturating_sub(10);
            }
            out.push(Candidato {
                pacote_id,
                modelo: nome,
                fabricante: fab,
                arch: a_modelo,
                classe,
                versao,
                data,
                assinatura,
                assinante,
                completo,
                motivo: achado.motivo,
                pontuacao: pontos,
                inf,
                secao_instalacao: secao,
                hardware_id: achado.hardware_id.clone(),
                tamanho: tam as u64,
            });
        }
    }
    Ok(out)
}
