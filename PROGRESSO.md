# Progresso — RustIDE

> Arquivo de acompanhamento do desenvolvimento. Atualizado ao final de cada etapa concluída.
> **Última atualização:** 2026-12-03 18:13
> **Fase atual:** P3 em andamento — M33 concluído
> **Próxima ação:** M34 (P3) — avaliar limites do editor do egui com arquivos grandes.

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
- [x] **M07** — Botão Parar e exibição do código de saída
- [x] **M08** — Distinguir stderr de stdout na saída
- [x] **M09** — Tornar o painel de saída somente leitura
- [x] **M10** — Limitar o crescimento da saída e adicionar botão Limpar
- [x] **M11** — Indicador de arquivo modificado e confirmação ao trocar/fechar
- [x] **M12** — Limpar o estado ao abrir outra pasta
- [x] **M13** — Árvore de diretórios recursiva com expandir/colapsar
- [x] **M14** — Mostrar erros de `read_dir` e de leitura de arquivo
- [x] **M15** — Separar `main.rs` em módulos
- [x] **M16** — Primeiros testes unitários
- [x] **M17** — Abas para múltiplos arquivos abertos

---

## P2 — Produtividade

- [x] **M18** — Atalhos de teclado (abrir, salvar, executar, fechar aba)
- [x] **M19** — Salvar como, novo arquivo, renomear e excluir
- [x] **M20** — Detectar alteração externa do arquivo antes de salvar
- [x] **M21** — Busca e substituição no arquivo aberto
- [x] **M22** — Busca no projeto
- [x] **M23** — Destaque de sintaxe
- [x] **M24** — Barra de status (linha/coluna, encoding, fim de linha)
- [x] **M25** — Persistir última pasta, comandos e histórico de comandos
- [x] **M26** — Tema, tamanho de fonte e preferências
- [x] **M27** — Tratar arquivos não UTF-8 e binários com aviso claro
- [x] **M28** — Hook de pre-commit local com fmt, clippy e testes

---

## P3 — IDE de verdade

- [x] **M29** — Integração com `clangd` (LSP): diagnósticos, completion e ir para definição
- [x] **M30** — Debug via DAP (`gdb`/`lldb`)
- [x] **M31** — Modelo de projeto/workspace com configurações de build salvas
- [x] **M32** — Terminal integrado
- [x] **M33** — Sistema de plugins
- [ ] **M34** — Avaliar limites do editor do egui com arquivos grandes
- [ ] **M35** — Validar caminhos ao abrir e salvar arquivos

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

### 2026-12-02 08:58 — M07 concluído

- `RunningProcess` passou a guardar PID e estado de parada (`AtomicU32` / `AtomicBool`).
- O comando é iniciado em um grupo de processos próprio (`process_group(0)`); `Parar` envia `SIGTERM` ao grupo e, após 2 s, `SIGKILL` se necessário.
- `ProcessEvent::Finished` agora carrega `ProcessExit { code, signal, stopped }`.
- A UI mostra o botão `Parar`, o estado `Parando...` e uma linha final com o código de saída (ou sinal/interrupção).
- Nova dependência direta: `libc` (já presente de forma transitiva no `Cargo.lock`).
- Adicionado teste `stop_terminates_process_group`.

### 2026-12-02 09:03 — M08, M09 e M10 concluídos

- Saída migrada de `String` para `VecDeque<OutputChunk>`, com tipo (`Command`, `Stdout`, `Stderr`, `Info`, `Error`).
- stdout e stderr mantêm o tipo até a renderização; stderr aparece em vermelho, comando em azul e mensagens informativas em cinza.
- Painel de saída virou um `Label` com `LayoutJob`: somente leitura, com seleção e cópia de texto.
- Limite de 512 KiB e 4096 blocos; blocos antigos são descartados e o último bloco é truncado em fronteira UTF-8.
- Botão `Limpar` adicionado ao painel.
- Adicionados testes `marks_stderr_separately` e `limits_output_growth`.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 5 testes passando.
- Binário debug recompilado e aberto por 6 s sem panic (fechado pelo timeout).

### 2026-12-02 09:18 — M11 concluído

- Adicionado estado `dirty` e título do editor marca arquivo modificado como `[modificado]`.
- Edição no `TextEdit` marca o arquivo como modificado; salvar com sucesso limpa o estado.
- Ações destrutivas (abrir outro arquivo, abrir pasta, fechar janela) passam por confirmação quando há alterações não salvas.
- Modal de confirmação oferece `Salvar`, `Descartar` e `Cancelar`; clique fora cancela.
- Fechamento da janela intercepta `close_requested` e envia `CancelClose` até confirmação; após confirmação, envia `ViewportCommand::Close`.
- `load_folder` agora limpa seleção/editor/dirty (adiantamento parcial útil para M12; limpeza completa do estado permanece em M12).
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 5 testes passando.

### 2026-12-02 09:25 — M12 concluído

- `load_folder` agora limpa estado da pasta anterior: saída, arquivos, seleção, editor, dirty, pending, comando.
- Se houver comando em execução ao trocar de pasta, o processo é interrompido antes da troca.
- Mensagem "Pasta aberta." é registrada após a limpeza.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 5 testes passando.

### 2026-12-02 09:35 — M13 concluído

- `files: Vec<PathBuf>` substituído por árvore recursiva `file_tree: Vec<FileNode>`.
- `FileNode` guarda `path`, `name`, `is_dir`, `expanded`, `loaded`, `children`.
- Diretórios são carregados de forma preguiçosa ao expandir; ordenação: diretórios primeiro, depois arquivos, alfabética case-insensitive.
- UI usa `CollapsingHeader` para pastas e `selectable_label` para arquivos.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 5 testes passando.

### 2026-12-02 09:42 — M14 concluído

- `read_dir_nodes` agora retorna `(Vec<FileNode>, Vec<String>)` e reporta erros de `read_dir` e de entradas individuais.
- `load_folder` e a expansão preguiçosa da árvore exibem erros no painel de saída.
- Erros de abertura de arquivo já eram exibidos; comportamento mantido.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 5 testes passando.

### 2026-12-02 09:52 — M15 concluído

- `main.rs` separado em módulos: `app`, `editor`, `fs`, `process`.
- `process.rs`: execução assíncrona, stop por grupo de processos, eventos e testes do runner.
- `fs.rs`: `FileNode` e leitura recursiva/preguiçosa de diretórios com erros.
- `editor.rs`: estado do editor (arquivo selecionado, texto, dirty, título).
- `app.rs`: estado da aplicação, saída, UI e integração dos módulos.
- Teste `limits_output_growth` preservado em `app::tests`.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 5 testes passando.

### 2026-12-02 09:58 — M16 concluído

- Adicionados testes unitários de filesystem (`read_dir_nodes` ordena e reporta erro em diretório ausente).
- Adicionado teste de estado do editor (`title` reflete dirty/clear).
- Suite atual: 7 testes passando (`app`, `editor`, `fs`, `process`).
- Verificação: `cargo fmt --all -- --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 7 testes passando.

### 2026-12-02 10:12 — M17 concluído

- `EditorState` agora gerencia múltiplos documentos (`OpenDocument`) com `active`, `dirty` por aba.
- Abrir arquivo já aberto ativa a aba existente; abrir novo arquivo adiciona aba.
- Barra de abas no editor com nome, indicador `*` para modificado e botão de fechar.
- Fechar aba suja usa confirmação; ações globais (abrir pasta/fechar app) confirmam quando há alterações não salvas.
- Salvar grava o documento ativo; confirmação de Salvar em ação global salva todos os dirty.
- Adicionados testes de editor para reuso de aba e ajuste de aba ativa ao fechar.
- Verificação: `cargo fmt --all -- --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 9 testes passando.

### 2026-12-02 10:20 — M18 concluído

- Adicionados atalhos de teclado: `Ctrl+O` (abrir pasta), `Ctrl+S` (salvar), `Ctrl+W` (fechar aba), `Ctrl+Enter` (executar comando).
- Atalhos são ignorados enquanto há confirmação modal pendente.
- Menu `Arquivo` exibe as combinações de teclas.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 9 testes passando.

### 2026-12-02 10:32 — M19 concluído

- Menu `Arquivo`: Salvar como, Novo arquivo, Renomear, Excluir.
- Salvar como usa diálogo nativo e atualiza o caminho da aba ativa.
- Novo arquivo/Renomear usam modal com entrada de nome; Excluir pede confirmação.
- Árvore de arquivos atualizada após operações de filesystem.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 9 testes passando.

### 2026-12-02 10:45 — M20 concluído

- `OpenDocument` guarda `disk_modified` (mtime) ao abrir e ao salvar.
- Antes de salvar, se o arquivo mudou no disco, a IDE exibe modal com `Sobrescrever`, `Recarregar` e `Cancelar`.
- Recarregar atualiza conteúdo/mtime e limpa dirty; sobrescrever salva forçado.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 9 testes passando.

### 2026-12-02 10:55 — M21 concluído

- Barra de busca/substituição no editor (abrir com `Ctrl+F`): buscar, próximo/anterior, substituir, substituir todos, case-sensitive.
- Seleção da ocorrência no `TextEdit` via estado do editor.
- Status com contagem/posição de ocorrências.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 9 testes passando.

### 2026-12-02 11:08 — M22 concluído

- Janela "Buscar no projeto" (`Ctrl+Shift+F`) com busca textual recursiva no workspace.
- Resultados mostram arquivo, linha, coluna e trecho; clique abre o arquivo e posiciona o cursor.
- Limite de 500 resultados e truncamento seguro de linhas longas.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 9 testes passando.

### 2026-12-02 11:20 — M23 concluído

- Adicionado `highlight.rs` com destaque simples para C/C++/Rust (comentários, strings, números, palavras-chave).
- `TextEdit` do editor usa layouter customizado via `crate::highlight::highlight`.
- Sem dependências novas; destaque aplicado por extensão de arquivo.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 9 testes passando.

### 2026-12-02 11:35 — M24 concluído

- Adicionada barra de status fixa no rodapé, abaixo do painel de saída.
- Exibe linha/coluna do cursor (caracteres, não bytes), quantidade selecionada e estado `Modificado`.
- Exibe encoding (`UTF-8`/`UTF-8 (BOM)`) e fim de linha detectado (`LF`, `CRLF`, `CR` ou `Misto`).
- Posição do cursor lida do `TextEditState` por caminho de arquivo, evitando troca de estado ao fechar abas.
- Adicionados testes para cálculo de linha/coluna e detecção de fim de linha.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 11 testes passando.

### 2026-12-02 11:48 — M25 concluído

- Novo módulo `persist` grava último folder, último comando e histórico em `state.conf`.
- Caminho de configuração: `$RUSTIDE_STATE_PATH` → `$XDG_CONFIG_HOME/rustide/state.conf` → `~/.config/rustide/state.conf`.
- Ao iniciar, restaura a última pasta (se existir) e o último comando digitado; pasta ausente gera aviso no painel.
- Histórico com até 50 comandos, sem duplicatas, exibido no seletor `Histórico` do painel de saída.
- Estado salvo ao abrir pasta, executar comando e fechar a janela.
- Formato texto com escape de `\`, `\n` e `\r`, sem dependências novas.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 15 testes passando.

### 2026-12-02 12:02 — M26 concluído

- `persist` agora grava `theme` (`system`/`dark`/`light`) e `font_size` junto ao restante do estado.
- Menu `Preferências` com seleção de tema e slider de fonte (9–32); mudanças aplicadas na hora e salvas.
- `apply_preferences` usa `ctx.set_theme` e ajusta todos os `TextStyle` (Small, Body, Monospace, Button, Heading).
- Destaque de sintaxe passou a resolver a fonte do `TextStyle::Monospace`, respeitando o tamanho configurado.
- Preferências restauradas no primeiro `logic` após o início.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 17 testes passando.

### 2026-12-02 12:15 — M27 concluído

- Abertura de arquivo passou a ler bytes e decodificar com `decode_text`, em vez de `read_to_string`.
- Detecta BOM UTF-16 (`FF FE`/`FE FF`), NUL nos primeiros 8 KiB (binário) e UTF-8 inválido.
- Arquivos não suportados não entram no editor; o painel mostra o motivo e orienta converter ou usar outro editor.
- Adicionados testes de classificação e de abertura de binário.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 19 testes passando.

### 2026-12-02 12:28 — M28 concluído

- Adicionado `.githooks/pre-commit` versionado, executando `cargo fmt --check`, Clippy com `-D warnings` e testes.
- Hook ativado neste clone via `git config core.hooksPath .githooks`.
- Teste negativo confirmado: commit com arquivo mal formatado foi recusado (exit 1, nenhum commit criado).
- Documentada a ativação em clones novos no README.
- Verificação: hook executado manualmente com sucesso; 19 testes passando.

### 2026-12-02 13:05 — M29 concluído

- Novo módulo `lsp` com cliente JSON-RPC 2.0 sobre stdio, framing `Content-Length` e thread de leitura.
- `clangd` iniciado sob demanda no primeiro arquivo C/C++, usando a pasta aberta como `rootUri`.
- Sincronização de documentos via `didOpen`/`didChange` (texto completo)/`didClose`, com fila até o `initialized`.
- Diagnósticos publicados pelo clangd exibidos na barra de status (erros/avisos do arquivo ativo) e na janela `LSP → Diagnósticos` (clique salta para a linha).
- Completion por `Ctrl+Espaço`/menu, em janela com as sugestões; clicar insere o texto no cursor.
- Ir para definição por `F12`/menu, abrindo o arquivo de destino e posicionando o cursor (conversão UTF-16 → índice de caracteres).
- Encerramento do clangd ao trocar de pasta, fechar aba, excluir/renomear arquivo e fechar a IDE.
- Dependências novas: `serde_json` e `url`.
- Testes: 27 unitários + 2 de integração ignorados por padrão (`clangd_publishes_diagnostics`, `clangd_completes_and_resolves_definition`), ambos validados com clangd 18.1.3.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 27 testes passando.

### 2026-12-02 22:09 — M31 concluído

- Detecção automática de sistema de build na pasta atual: CMake, Cargo, Meson, Make e Ninja.
- CMake novo configura com `-DCMAKE_EXPORT_COMPILE_COMMANDS=ON`, alimentando o clangd; builds existentes usam `cmake --build build`.
- Compilação de arquivo único para C (`cc -std=c17`), C++ (`c++ -std=c++17`) e Rust (`rustc`), com binário em `build/<stem>`.
- Menu `Compilar` e botões no painel de saída; atalhos `Ctrl+B` (projeto) e `Ctrl+Shift+B` (arquivo atual).
- Configurações de build nomeadas (nome, comando e pasta) persistidas em `state.conf` (`build=<nome>\t<comando>\t<pasta>`), com limite de 20.
- Configurações globais (sem pasta) e por pasta; nomes repetidos na mesma pasta são atualizados.
- Antes de compilar, todos os arquivos sujos são salvos; ações são recusadas com processo em execução.
- Novos testes: `quotes_shell_arguments`, `detects_project_build_systems`, `builds_single_file_command`, `filters_build_configs_by_folder`, `parses_build_configs_and_skips_invalid`.
- Validação manual: compilação de C++ único e projeto CMake (`cmake ok`), com `compile_commands.json` gerado.
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 34 testes (32 passando + 2 ignorados).

### 2026-12-02 22:26 — M30 concluído

- Novo módulo `dap` com cliente DAP sobre stdio e framing `Content-Length`.
- Adaptadores tentados em ordem: `gdb --interpreter=dap`, `lldb-dap`, `lldb-vscode`; GDB 15.1 validado.
- `initialize` seguido de `launch`, `setBreakpoints`, `configurationDone`, `stackTrace`, `scopes` e `variables`.
- Breakpoints por arquivo/linha com `F9`, lista na janela de depuração, remoção e atualização em tempo real.
- Controles: `F5` iniciar/continuar, `F10` próximo, `F11` entrar, `Shift+F11` sair e `Shift+F5` parar.
- Janela `Depuração` com status, pilha de chamadas (frames clicáveis), variáveis por escopo e expansão sob demanda de variáveis compostas.
- Ao parar, o arquivo e a linha são abertos automaticamente; saída do programa e do adaptador vão para o painel de saída.
- Diálogo de início aceita executável e argumentos; candidatos comuns são pré-preenchidos e `build/` é varrido em busca de executáveis.
- Todos os arquivos sujos são salvos antes de iniciar; a sessão é encerrada ao trocar de pasta ou fechar a IDE.
- Testes novos: framing DAP, parsing de pilha/escopos/variáveis/threads, argumentos com aspas e integração real com gdb (ignorada por padrão).
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 40 testes (37 passando + 3 ignorados).

### 2026-12-02 22:33 — repositório publicado no GitHub

- Remote `origin` adicionado: `git@github.com:usergabrielXXX/rustide.git`.
- Autenticação SSH verificada; repositório remoto estava vazio.
- Branch `main` enviada com `git push -u origin main`; tracking configurado.
- Decisão anterior de manter o projeto apenas local foi revista a pedido do autor.
- Documentação atualizada para refletir o remote e a sincronização.

### 2026-12-02 22:51 — M32 concluído

- Zoom migrado para teclado: `Ctrl++` aumenta e `Ctrl+-` diminui a fonte (9–32), persistindo a preferência; os botões `−`/`+` continuam no menu.
- Novo módulo `terminal` com PTY nativo via `libc::openpty`; o `$SHELL` roda em sessão própria com `TIOCSCTTY`, `TERM=xterm-256color` e redimensionamento por `TIOCSWINSZ`.
- Parser ANSI mínimo: CR/LF, tabulação, backspace, movimento/limpeza de cursor, scrollback limitado e descarte de cores.
- Aba `Terminal` no painel inferior, com `Novo`, `Limpar`, `Encerrar`, `Reabrir`, shell/pasta e estado; foco explícito e cursor visual.
- Entrada interativa completa: texto/colar, `Enter`, `Backspace`, `Tab`, `Shift+Tab`, setas, `Home`/`End`, `Delete`, `PageUp`/`PageDown`, `F1`–`F12` e `Ctrl+letra` (incluindo `Ctrl+C`/`Ctrl+D`/`Ctrl+L`).
- Execução de programas no terminal: `Ctrl+F5` usa o último programa ou abre o diálogo; menu `Executar` permite escolher programa/argumentos ou rodar o comando atual. O comando faz `cd` para a pasta do programa e informa o código de saída.
- Atalhos globais ficam desativados com o terminal focado, exceto o zoom; ao trocar de pasta ou fechar a IDE o terminal é encerrado com `SIGHUP`.
- Novos testes: 5 do parser ANSI, 1 de `display_text`, 1 de mapeamento de teclas e 1 de integração real com PTY (ignorado por padrão).
- Verificação: `cargo fmt --check` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 48 testes (44 passando + 4 ignorados); os 4 ignorados também passaram (`gdb`, 2× `clangd` e PTY).
- Binário debug recompilado e aberto por 6 s sem panic (fechado pelo timeout).

### 2026-12-03 18:13 — M33 concluído

- Novo módulo `plugin` com manifesto JSON (`name`, `command`, `description` opcional).
- Plugins carregados de `<workspace>/plugins/*.json`, `<workspace>/.rustide/plugins/*.json` e `~/.config/rustide/plugins/*.json`; avisos de manifestos inválidos vão para a saída.
- Menu `Plugins` com recarregar, abrir pasta de plugins do usuário e execução de plugins carregados.
- Execução via `RunningProcess::spawn_with_env`, com contexto em `RUSTIDE_WORKSPACE`, `RUSTIDE_FILE` e `RUSTIDE_FILE_DIR`; saída no painel `Saída`.
- Plugin de exemplo incluído no repositório: `plugins/hello.json`.
- Testes novos: carregamento de manifesto válido, rejeição de manifesto inválido, leitura de diretório com erros ausentes/JSON inválido e execução real de plugin de exemplo.
- Verificação: `cargo fmt --all` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` com 52 testes (48 passando + 4 ignorados).

---

## Decisões

- Versionamento com remote `origin` no GitHub (`git@github.com:usergabrielXXX/rustide.git`), branch `main` sincronizada; a decisão inicial de manter apenas local foi revista.
- Identidade git local configurada: `Gabriel <gabriel@localhost>` (pode ser ajustada depois).
- `target/` permanece fora do repositório por ser cache regenerável.
- Hook de pre-commit versionado em `.githooks/` e ativado com `core.hooksPath`, sem depender de CI externo.
- LSP usa `clangd` externo via JSON-RPC sobre stdio, sem embutir um servidor de linguagem; `clangd` é opcional e sua ausência não impede o restante da IDE.
- Build usa ferramentas externas detectadas na pasta (`cmake`, `cargo`, `meson`, `make`, `ninja`) e compiladores portáveis (`cc`, `c++`, `rustc`), sem integrar bibliotecas de build.
- Configurações de build ficam no mesmo `state.conf` (formato texto com escape de `\t`), com escopo global ou por pasta.
- Depuração usa DAP externo via `gdb --interpreter=dap`, com fallback para `lldb-dap`/`lldb-vscode`; nenhum depurador é embutido.
- Breakpoints são mantidos em memória por caminho/linha e reenviados ao adaptador; não são persistidos entre execuções da IDE.
- Variáveis compostas são carregadas sob demanda (ao expandir o nó), evitando consultas em cascata em estruturas grandes.
- Terminal integrado usa PTY nativo (`libc::openpty` + `setsid`/`TIOCSCTTY`) e um parser ANSI mínimo próprio, sem adicionar dependências.
- A execução de programas (`Ctrl+F5`) acontece no terminal integrado; o painel `Saída` continua reservado para comandos não interativos e mensagens da IDE.
- Zoom passou a ser por teclado (`Ctrl++`/`Ctrl+-`), mantendo os botões no menu de preferências.
- Atalhos globais são ignorados quando o terminal está focado, exceto o zoom; o objetivo é não interferir no shell.
- Plugins são externos, baseados em manifesto JSON e execução de comando via shell; sem API interna/RPC, sem sandbox e sem UI customizada por plugin. O formato é intencionalmente simples para cumprir M33 com baixo risco.

---

## Próximos passos (P3)

1. M34 — avaliar limites do editor do egui com arquivos grandes.
2. M35 — validar caminhos ao abrir e salvar arquivos.

---

## Como retomar

```bash
cd ~/rustide
git config core.hooksPath .githooks   # se ainda não estiver ativo
git status
cargo check --workspace
cargo clippy --workspace --all-targets
cargo test --workspace
```

Consultar também `README.md` e `RustIDE_melhorias.xlsx` (aba “Melhorias”).
