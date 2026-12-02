# Progresso — RustIDE

> Arquivo de acompanhamento do desenvolvimento. Atualizado ao final de cada etapa concluída.
> **Última atualização:** 2026-12-02 08:54
> **Fase atual:** P1 em andamento — M06 concluído
> **Próxima ação:** M07 — botão Parar e exibição do código de saída.

---

## P0 — Higiene do projeto

- [x] **M01** — Formatar o código com `cargo fmt --all`
- [x] **M02** — Criar repositório git local e fazer o primeiro commit
- [x] **M03** — Atualizar o binário debug (`cargo build`)
- [x] **M04** — Corrigir trechos do README (feito: “oculta” → “mostra”; removida referência a `QSyntaxHighlighter`)
- [x] **M05** — Revisar o `.gitignore`

---

## P1 — Usabilidade básica

- [x] **M06** — Executar comandos em thread separada com saída em tempo real
- [ ] **M07** — Botão Parar e exibição do código de saída
- [ ] **M08** — Distinguir stderr de stdout na saída
- [ ] **M09** — Tornar o painel de saída somente leitura
- [ ] **M10** — Limitar o crescimento da saída e adicionar botão Limpar
- [ ] **M11** — Indicador de arquivo modificado e confirmação ao trocar/fechar
- [ ] **M12** — Limpar o estado ao abrir outra pasta
- [ ] **M13** — Árvore de diretórios recursiva com expandir/colapsar
- [ ] **M14** — Mostrar erros de `read_dir` e de leitura de arquivo
- [ ] **M15** — Separar `main.rs` em módulos
- [ ] **M16** — Primeiros testes unitários
- [ ] **M17** — Abas para múltiplos arquivos abertos

---

## Log de andamento

### 2026-12-02 04:15 — P0 iniciado

- Estado verificado:
  - `cargo check` OK;
  - Clippy sem avisos;
  - 0 testes;
  - `cargo fmt --check` com 66 linhas de diferença;
  - binário debug de 30/11/2026, fonte de 02/12/2026 (binário desatualizado);
  - projeto ainda sem git.
- Identidade git global ausente (`user.name` e `user.email` vazios).
- Decisão: configurar identidade **apenas no repositório local**, sem remote/GitHub.

### 2026-12-02 04:16 — M01 concluído

- Executado `cargo fmt --all`.
- `cargo fmt --all -- --check` passou sem diferenças.
- `main.rs` formatado (66 linhas de diff eliminadas).

### 2026-12-02 04:17 — M03 concluído

- Executado `cargo build -p rustide-ui`.
- Binário atualizado: `target/debug/rustide-ui` (02/12/2026 04:16, ~399 MB).
- Build concluído em 7 s (cache aquecido).

### 2026-12-02 04:18 — M02 concluído

- Repositório git local criado com `git init -b main`.
- Identidade configurada apenas no repositório: `Gabriel <gabriel@localhost>`.
- Primeiro commit: `0179aab` — “Initial commit: MVP da RustIDE”.
- 8 arquivos versionados (código, README, PROGRESSO, planilha, Cargo).
- Nenhum remote configurado (`git remote -v` vazio).
- `git status` limpo após o commit.

### 2026-12-02 04:19 — M05 concluído

- `.gitignore` revisado; adicionado `*.rs.bk` aos padrões existentes.
- `target/` confirmado como ignorado (`git check-ignore`).
- `git status` continua limpo após o build.

### 2026-12-02 04:20 — P0 concluído

- M01, M02, M03, M04 e M05 concluídos.
- Código formatado, binário atualizado, git local ativo e `.gitignore` revisado.
- Próxima etapa: P1, começando por M06 (execução assíncrona).

### 2026-12-02 04:22 — Verificação final do P0

- `cargo fmt --all -- --check`: OK.
- `cargo clippy --workspace --all-targets`: sem avisos.
- `cargo test --workspace`: 0 testes, execução OK.
- Documentação do P0 commitada em `746c78d`.
- `git status` limpo; nenhum remote configurado.

### 2026-12-02 08:54 — M06 concluído

- `run_command` agora apenas inicia um `RunningProcess`; o comando roda em thread separada.
- stdout e stderr são lidos por duas threads leitoras e enviados por canal (`mpsc`) para a UI.
- `App::logic` drena os eventos a cada frame e pede repaint a cada 30 ms enquanto houver processo ativo.
- Saída aparece em fluxo, sem bloquear a interface; o botão `Executar` fica desabilitado durante a execução.
- Eventos criados: `Output(String)`, `Finished(Option<i32>)` e `Failed(String)`.
- Adicionados 2 testes: streaming antes do término e propagação do código de saída.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 2 testes passando.

---

## Decisões

- Versionamento **somente local**; nenhum remote foi configurado.
- Identidade git local configurada: `Gabriel <gabriel@localhost>` (pode ser ajustada depois).
- `target/` permanece fora do repositório por ser cache regenerável.

---

## Próximos passos (depois do P0)

1. M06 — execução de comandos em thread separada com saída em tempo real.
2. M09/M10 — saída somente leitura e botão Limpar.
3. M11/M12 — dirty state e limpeza ao trocar de pasta.
4. M13/M15/M16 — árvore recursiva, modularização e primeiros testes.

---

## Como retomar

```bash
cd ~/rustide
git status
cargo check --workspace
cargo clippy --workspace --all-targets
cargo test --workspace
```

Consultar também `README.md` e `RustIDE_melhorias.xlsx` (aba “Melhorias”).
