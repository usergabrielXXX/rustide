# RustIDE

Protótipo pessoal de uma IDE em Rust, inspirada no Code::Blocks e com toques de UX do Visual Studio.

> **Status:** MVP inicial funcional, em desenvolvimento.
> **Última revisão deste documento:** 02/12/2026.
> **Decisão de stack:** manter Rust + egui (a migração para C++20 + Qt foi considerada e descartada).

---

## 1. Objetivo

Construir uma IDE leve para projetos C/C++ (e, se fizer sentido, outras linguagens), com foco em:

- abrir uma pasta de projeto;
- navegar e editar arquivos;
- compilar e executar comandos mostrando a saída;
- evoluir depois para destaque de sintaxe, LSP e debug.

### MVP definido inicialmente

- [x] Abrir uma pasta
- [x] Listar arquivos
- [x] Editar e salvar arquivos
- [x] Executar comandos de build/run e mostrar saída

---

## 2. Stack e ambiente

| Item | Valor |
|---|---|
| Linguagem | Rust 1.100.0 (edition 2024) |
| UI | `eframe` / `egui` 0.37 |
| Diálogos nativos | `rfd` 0.18 |
| Build | Cargo workspace |
| Licença | GPL-3.0-or-later |
| SO de desenvolvimento | Linux Mint 22.3 (base Ubuntu 24.04), x86_64 |
| Dependências diretas | 5 (`eframe`, `rfd`, `libc`, `serde_json`, `url`) |

O projeto é um workspace com um único crate: `crates/rustide-ui`.

---

## 3. Estado atual (resumo)

| Aspecto | Estado |
|---|---|
| Compilação (`cargo check`) | ✅ OK |
| Clippy | ✅ sem avisos |
| Testes | ✅ 52 testes (48 unitários + 4 de integração ignorados por padrão: 2 com clangd, 1 com gdb e 1 com PTY) |
| Formatação (`cargo fmt --check`) | ✅ OK (sem diferenças) |
| Versionamento | ✅ git na branch `main`, com remote `origin` no GitHub |
| Binário debug | ✅ atualizado em 02/12/2026 |
| Tamanho de `target/` | 4,0 GB (cache de build, regenerável) |
| Código-fonte | 8398 linhas em 11 módulos Rust (`app`, `dap`, `editor`, `fs`, `highlight`, `lsp`, `persist`, `plugin`, `process`, `terminal`, `main`) |
| Documentação | este README + `PROGRESSO.md` |

> O binário `target/debug/rustide-ui` foi recompilado em 03/12/2026 18:13 e reflete o fonte atual.

---

## 4. O que já foi feito

### 4.1 Estrutura do projeto

```
rustide/
├── Cargo.toml                 # workspace
├── Cargo.lock
├── .gitignore                 # ignora /target
├── .githooks/
│   └── pre-commit             # fmt + clippy + testes
├── README.md
├── plugins/
│   └── hello.json             # plugin de exemplo
└── crates/
    └── rustide-ui/
        ├── Cargo.toml         # eframe + rfd + libc + serde_json + url
        └── src/
            ├── main.rs        # entrada da aplicação
            ├── app.rs         # estado, saída e UI
            ├── dap.rs         # cliente DAP (gdb/lldb) para depuração
            ├── editor.rs      # estado do editor
            ├── fs.rs          # árvore de arquivos
            ├── highlight.rs   # destaque de sintaxe
            ├── lsp.rs         # cliente clangd (JSON-RPC sobre stdio)
            ├── persist.rs     # estado entre execuções
            ├── plugin.rs      # carregamento e execução de plugins
            ├── process.rs     # execução assíncrona de comandos
            └── terminal.rs    # terminal integrado (PTY + parser ANSI mínimo)
```

### 4.2 Janela e layout

- Janela nativa de 1280×720 com `eframe::run_native`.
- Layout em painéis:
  - menu superior (`Arquivo`, `Buscar`, `Compilar`, `Executar`, `Depurar`, `LSP`, `Plugins`, `Preferências`, `Ajuda`);
  - árvore de arquivos à esquerda (260 px, redimensionável);
  - editor central;
  - painel inferior com abas `Saída` e `Terminal` (220 px, redimensionável);
  - barra de status no rodapé (linha/coluna, seleção, encoding e fim de linha).
- Tema e widgets padrão do egui.

### 4.3 Abrir pasta

- Menu `Arquivo → Abrir pasta...`.
- Diálogo nativo via `rfd::FileDialog::pick_folder`.
- Monta uma árvore recursiva de arquivos e subpastas, com expandir/colapsar (carregamento preguiçoso).
- Mostra o caminho da pasta aberta no painel esquerdo.

### 4.4 Editor

- Abre arquivos de texto UTF-8 ao clicar na lista ou na árvore.
- Arquivos binários, UTF-16 ou com bytes inválidos não são abertos: o painel de saída mostra um aviso claro com o motivo.
- Suporta múltiplas abas: cada arquivo aberto tem seu próprio texto e estado de modificado.
- Barra de abas com indicador `*` para alterações não salvas e botão `x` para fechar aba.
- Editor multilinha em fonte monoespaçada (`TextStyle::Monospace` + `code_editor()`).
- Mostra o caminho completo do arquivo ativo no topo do painel central; arquivos com alterações não salvas exibem `[modificado]`.
- Rolagem horizontal e vertical.

### 4.5 Salvar

- Menu `Arquivo → Salvar`.
- Grava o conteúdo do documento ativo via `fs::write`.
- Ao salvar com sucesso, o estado modificado daquele documento é limpo.
- Mensagens de sucesso/erro vão para o painel de saída.
- Suporta “Salvar como...”, “Novo arquivo...”, “Renomear...” e “Excluir...” no menu Arquivo (com confirmação onde aplicável).
- Ao fechar aba suja, abrir pasta ou fechar a janela com alterações pendentes, a IDE pede confirmação (`Salvar`, `Descartar`, `Cancelar`).

### 4.6 Executar comandos

- Campo de comando no painel inferior, com exemplos no placeholder:
  `cargo build`, `./main`, `cmake --build build`.
- Botão `Executar` ou tecla Enter.
- Executa via `bash -lc <comando>` no diretório da pasta aberta.
- O botão `No terminal` (e o menu `Executar`) envia o comando atual para o terminal integrado, onde ele fica interativo.
- O comando roda em **thread separada**: a interface continua responsiva durante builds longos.
- stdout e stderr são lidos por threads próprias e transmitidos à UI por canal, aparecendo **em tempo real**.
- O botão `Executar` fica desabilitado enquanto há um comando em execução.
- O botão `Parar` envia `SIGTERM` ao grupo de processos do comando; se necessário, envia `SIGKILL` após 2 s.
- Ao final, o painel mostra o código de saída (ou o sinal que encerrou o processo).
- Se nenhuma pasta estiver aberta, usa o diretório atual do processo.

### 4.7 Saída

- Painel inferior com histórico acumulado dos comandos.
- Fonte monoespaçada, rolagem automática para o final.
- Somente leitura: o texto pode ser selecionado e copiado, mas não editado.
- Cores por origem: comando em azul, stderr em vermelho, mensagens informativas em cinza.
- Histórico limitado a 512 KiB / 4096 blocos, com botão `Limpar`.
- Mostra o comando executado antes da saída.
- Histórico dos últimos 50 comandos, acessível pelo seletor `Histórico`.
- Ao reabrir, a IDE restaura a última pasta e o último comando digitado.
- Estado salvo em `$XDG_CONFIG_HOME/rustide/state.conf` (ou `~/.config/rustide/state.conf`), sobrescrevível por `RUSTIDE_STATE_PATH`.

### 4.8 Preferências

- Menu `Preferências` com tema (`Sistema`, `Escuro`, `Claro`) e tamanho da fonte (9–32).
- As preferências são aplicadas imediatamente e restauradas ao iniciar.
- O tamanho de fonte afeta editor, saída e demais textos da interface.
- **Zoom por teclado:** `Ctrl++` aumenta e `Ctrl+-` diminui a fonte; os mesmos controles aparecem no menu `Preferências`. O zoom continua funcionando com o terminal focado.

### 4.9 Integração LSP com clangd

- Inicia o `clangd` sob demanda ao abrir o primeiro arquivo C/C++ da pasta aberta.
- Transporte JSON-RPC 2.0 sobre `stdin`/`stdout`, com framing `Content-Length`, thread de leitura e canal `mpsc` para a UI.
- Sincronização de documentos com `didOpen`, `didChange` (texto completo) e `didClose`.
- **Diagnósticos** publicados pelo clangd aparecem na barra de status (erros/avisos do arquivo ativo) e na janela `LSP → Diagnósticos`, com clique para pular até a linha.
- **Completion:** `Ctrl+Espaço` ou `LSP → Completar` abre uma janela com as sugestões do clangd; clicar em uma sugestão insere o texto no cursor.
- **Ir para definição:** `F12` ou `LSP → Ir para definição` abre o arquivo de destino e posiciona o cursor.
- `LSP → Reiniciar clangd` encerra o processo; ele volta a iniciar ao abrir/editar um arquivo C/C++.
- Ao trocar de pasta, fechar abas ou encerrar a IDE, os documentos são fechados e o processo é finalizado.
- Se o `clangd` não estiver instalado, a falha é exibida no painel de saída sem derrubar a aplicação.

Para habilitar, instale o clangd (por exemplo, `sudo apt install clangd`). Sem ele, os demais recursos continuam funcionando.

### 4.10 Compilação e configurações de build

- Menu `Compilar` com `Compilar projeto (Ctrl+B)` e `Compilar arquivo atual (Ctrl+Shift+B)`; os mesmos botões ficam no painel de saída.
- **Detecção automática do sistema de build** na pasta atual:
  - `CMakeLists.txt` → `cmake --build build` (ou configure com `cmake -S . -B build -DCMAKE_EXPORT_COMPILE_COMMANDS=ON && cmake --build build` quando ainda não há build);
  - `Cargo.toml` → `cargo build`;
  - `meson.build` → `meson compile -C build` (com `meson setup build` quando necessário);
  - `Makefile`/`makefile`/`GNUmakefile` → `make`;
  - `build.ninja` → `ninja`.
- Sem sistema de build detectado, `Compilar projeto` recorre à compilação do arquivo atual.
- **Arquivo único:** C (`cc -std=c17`), C++ (`c++ -std=c++17`) e Rust (`rustc`) geram o binário em `build/<nome-do-arquivo>`; cabeçalhos e outras extensões pedem compilação pelo projeto.
- Antes de compilar, todos os arquivos sujos são salvos; com um comando em execução, a ação é recusada com aviso.
- **Configurações nomeadas:** `Compilar → Salvar comando como configuração...` grava nome, comando e pasta no `state.conf`; ficam disponíveis no menu e podem ser removidas.
- Configurações sem pasta valem para qualquer projeto (globais); configurações com pasta aparecem apenas no projeto correspondente.
- Limite de 20 configurações salvas; nomes repetidos na mesma pasta são atualizados em vez de duplicados.

### 4.11 Depuração via DAP (gdb/lldb)

- Usa o **Debug Adapter Protocol** sobre stdio com `gdb --interpreter=dap`; se o gdb não estiver disponível, tenta `lldb-dap` e `lldb-vscode`.
- Menu `Depurar → Iniciar com programa/argumentos...` abre um diálogo com o executável e os argumentos. O campo do executável é pré-preenchido com candidatos comuns (`build/<arquivo>`, `target/debug/<projeto>`) e, se necessário, procura um executável em `build/`.
- O programa precisa estar compilado; use `Ctrl+B` antes. Todos os arquivos sujos são salvos ao iniciar.
- **Breakpoints:** `F9` alterna um breakpoint na linha do cursor; a janela de depuração lista os breakpoints, permite pular até eles e removê-los. Alterações são enviadas ao depurador em tempo real.
- **Controle:** `F5` inicia ou continua, `F10` executa o próximo passo, `F11` entra na função, `Shift+F11` sai da função e `Shift+F5` encerra a sessão.
- Ao parar em um breakpoint, a IDE abre automaticamente o arquivo e a linha correspondentes e mostra a janela `Depuração`.
- A janela exibe o status, a pilha de chamadas (clique em um frame para inspecionar o contexto e pular para o código) e as variáveis por escopo (`Locals`, `Arguments`, `Globals` etc.).
- Variáveis compostas podem ser expandidas sob demanda; os filhos são carregados via DAP quando o nó é aberto.
- `stdout`, `stderr` e mensagens do adaptador aparecem no painel de saída.
- Se nenhum adaptador estiver instalado, a falha é exibida no painel sem derrubar a IDE.

Para habilitar, instale o GDB 14+ (`sudo apt install gdb`) ou o `lldb-dap`. Sem depurador, os demais recursos continuam funcionando.

### 4.12 Terminal integrado

- Aba `Terminal` no painel inferior, ao lado de `Saída`; menu `Executar → Abrir terminal`.
- O shell é o `$SHELL` do usuário (ou `/bin/bash`), executado em um **pseudo-terminal (PTY)** nativo via `libc::openpty`, com sessão e terminal controlador próprios.
- Entrada e saída são interativas: `Enter`, `Backspace`, `Tab`, setas, `Home`/`End`, `Delete`, `PageUp`/`PageDown`, `Ctrl+C`/`Ctrl+D`/`Ctrl+L` e demais combinações `Ctrl+letra` são enviadas ao shell.
- `Ctrl+V`/colar do sistema envia o texto para o terminal; o tamanho do PTY acompanha o painel (colunas/linhas) e o shell recebe `SIGWINCH`.
- O parser ANSI mínimo interpreta quebras de linha, retorno de carro, tabulação, cursor, limpeza de tela/linha e descarta sequências de cor.
- **Executar programa no terminal:** `Ctrl+F5` executa o último programa (ou abre o diálogo de programa/argumentos) dentro do terminal, com `cd` para a pasta do projeto e mensagem de código de saída. O menu `Executar` também permite escolher programa/argumentos ou rodar o comando atual.
- Botões `Novo`, `Limpar`, `Encerrar` e `Reabrir`; a barra mostra shell, pasta atual e estado.
- Ao fechar a IDE ou trocar de pasta, o terminal é encerrado com `SIGHUP` no grupo de processos.
- Quando o terminal está focado, os demais atalhos globais da IDE são ignorados (exceto `Ctrl++`/`Ctrl+-`), para não interferir no shell.

### 4.13 Plugins

- Menu `Plugins` lista plugins carregados e permite recarregar.
- Manifestos JSON em `<workspace>/plugins/*.json`, `<workspace>/.rustide/plugins/*.json` e `~/.config/rustide/plugins/*.json`.
- Formato mínimo: `name`, `command`; opcional `description`.
- O comando roda via `bash -lc` no diretório do workspace/arquivo atual, com saída no painel `Saída`.
- Variáveis de contexto disponíveis: `RUSTIDE_WORKSPACE`, `RUSTIDE_FILE`, `RUSTIDE_FILE_DIR`.
- Exemplo incluído no repositório: `plugins/hello.json`.

---

## 5. Pontos fortes

1. **MVP realmente funcional:** abre pasta, edita, salva e executa comandos.
2. **Código modularizado:** aplicação separada em `app`, `dap`, `editor`, `fs`, `highlight`, `lsp`, `persist`, `plugin`, `process` e `terminal`, facilitando manutenção e testes.
3. **Stack moderna:** Rust edition 2024, `eframe`/`egui` 0.37.
4. **Segurança de memória do Rust:** sem gerenciamento manual de memória; há apenas um `unsafe` pontual e isolado para enviar sinal ao grupo de processos.
5. **Poucas dependências diretas:** `eframe`, `rfd`, `libc`, `serde_json` e `url`.
6. **Compilação incremental rápida:** `cargo check`/`clippy` terminam em poucos segundos com o cache atual.
7. **Clippy limpo:** nenhum aviso no estado atual.
8. **Layout já próximo de uma IDE:** menu, árvore, editor e console separados.
9. **Execução e build flexíveis:** como usa o shell, aceita Cargo, CMake, Make, scripts etc.; além disso, detecta o sistema de build e oferece compilação de projeto/arquivo com um clique.
10. **Base boa para evoluir:** a estrutura atual permite adicionar árvore recursiva, abas, LSP, DAP e terminal sem reescrever tudo.
11. **Depuração nativa via DAP:** breakpoints, step, pilha e variáveis funcionam com o `gdb` do sistema, sem embutir um depurador.
12. **Terminal integrado de verdade:** PTY nativo com shell interativo, sem dependências novas, além de execução de programas e comandos no próprio terminal.
13. **Plugins simples por manifesto:** plugins externos JSON podem ser carregados e executados com contexto do editor.
14. **GitHub como remote:** histórico versionado localmente e publicado em `git@github.com:usergabrielXXX/rustide.git`.
15. **Versionamento e formatação:** branch `main` sincronizada com `origin`, e código formatado com rustfmt.

---

## 6. Pontos fracos e limitações

### 6.1 Funcionalidades ausentes

- Árvore de diretórios recursiva sem ações de refresh, renomear, excluir ou criar arquivos.
- Destaque de sintaxe simples (C/C++/Rust) via tokenizer próprio; pode evoluir para syntect/tree-sitter.
- LSP limitado a `clangd` e aos recursos de diagnósticos, completion e ir para definição; ainda não há hover, assinatura de funções, renomear símbolo ou code actions.
- Debug limitado a breakpoints por linha, execução passo a passo e inspeção de variáveis; ainda sem breakpoints condicionais, watchpoints, avaliação de expressões ou memória.
- Busca no projeto é textual simples (sem regex/replace em lote).
- Sem “Novo projeto”. (Operações básicas de arquivo já existem: novo, salvar como, renomear, excluir.)
- Modelo de projeto/workspace parcial: há detecção de sistema de build e configurações de build salvas, mas ainda sem targets, perfis ou “Novo projeto”.
- Terminal integrado cobre shell interativo e ANSI básico, mas ainda não interpreta cores, mouse ou aplicações de tela cheia (`vim`/`htop` podem renderizar de forma limitada).
- Sistema de plugins ainda é simples: manifesto JSON + comando externo, sem API interna, eventos, UI customizada ou sandbox.
- Barra de status mostra linha/coluna, seleção, encoding e fim de linha, mas ainda não permite alternar o fim de linha ou o encoding.

### 6.2 UX e edição

- Atalhos implementados: `Ctrl+O` (abrir pasta), `Ctrl+S` (salvar), `Ctrl+W` (fechar aba), `Ctrl+F` (buscar), `Ctrl+Shift+F` (buscar no projeto), `Ctrl+Enter` (executar comando), `Ctrl+B` (compilar projeto), `Ctrl+Shift+B` (compilar arquivo atual), `Ctrl+F5` (executar programa no terminal), `Ctrl++`/`Ctrl+-` (zoom), `Ctrl+Espaço` (completion via clangd), `F12` (ir para definição), `F5` (iniciar/continuar depuração), `Shift+F5` (parar), `F9` (alternar breakpoint), `F10` (próximo) e `F11`/`Shift+F11` (entrar/sair).
- Preferências cobrem tema e tamanho de fonte; ainda não há escolha de família de fonte, espaçamento ou layout.
- Editor do egui ainda é limitado para uso intenso: seleção, IME, acessibilidade e arquivos grandes não têm o mesmo nível de maturidade de editores dedicados.

### 6.3 Execução de comandos

- Não há **timeout automático**; o encerramento depende do usuário clicar em `Parar` ou `Ctrl+C` no terminal.
- O painel `Saída` usa `bash -lc`, que carrega o perfil de login do shell; o terminal integrado usa `$SHELL` em um PTY. O ambiente pode variar entre os dois.
- Histórico de comandos é global (últimos 50); configurações de build salvas existem, mas ainda não há targets/perfis nem detecção de múltiplos build systems na mesma pasta.

### 6.4 Robustez e tratamento de erros

- Só edita arquivos UTF-8; binários, UTF-16 e encodings diferentes são recusados com aviso explicativo no painel de saída (sem converter automaticamente).
- Erros de leitura de diretório/arquivo são exibidos no painel.
- Ao abrir outra pasta, o estado anterior é limpo (saída, editor, seleção, comando, dirty); se houver comando em execução, ele é interrompido.
- Detecta alteração externa antes de salvar e oferece sobrescrever/recarregar/cancelar.
- `unwrap_or_else` no diretório atual evita panic, mas o fallback pode confundir o usuário.

### 6.5 Engenharia e processo

- **Cobertura de testes ainda limitada:** 48 testes unitários + 4 de integração ignorados por padrão (2 com clangd, 1 com gdb e 1 com PTY); não há testes de UI automatizados.
- Hook de pre-commit local roda `fmt`, Clippy e testes antes de cada commit; ainda não há CI externo.
- Histórico git ainda curto: primeiro commit em 02/12/2026; remote `origin` configurado no GitHub.
- README e planilha de melhorias precisam ser mantidos sincronizados com o código.
- Ainda falta ampliar cobertura de testes para filesystem/UI e cenários de integração.
- `target/` ocupa 4,0 GB; é regenerável, mas pesa em backups.
- O binário debug tem ~400 MB (esperado no perfil debug).

### 6.6 Segurança

- Executa comandos arbitrários via shell — comportamento esperado em uma IDE, mas sem confirmação, sandbox ou escopo restrito ao projeto.
- Não há validação de caminhos ao salvar/abrir.

---

## 7. Riscos técnicos

1. **egui como editor de código** pode se tornar um limite conforme o projeto crescer; se isso acontecer, avaliar um widget de editor dedicado ou outra stack.
2. **Código concentrado em um arquivo** tende a dificultar a manutenção depois de adicionar abas, LSP e debug.
3. **Histórico git ainda inicial:** o valor do versionamento depende de commits regulares.

---

## 8. Próximos passos sugeridos

### Prioridade 0 — higiene do projeto

- [x] `git init` local e primeiro commit (remote GitHub adicionado depois).
- [x] Rodar `cargo fmt --all`.
- [x] Rodar `cargo build` para atualizar o binário.
- [x] Revisar o `.gitignore` (já ignora `/target`).

### Prioridade 1 — usabilidade básica

- [x] Estado “modificado” por arquivo + confirmação ao trocar/fechar.
- [x] Execução assíncrona de comandos (thread + canal) e saída em tempo real.
- [x] Botão “Parar” e exibição do código de saída.
- [x] Distinção visual entre stdout e stderr.
- [x] Painel de saída somente leitura, com limite de tamanho e botão Limpar.
- [x] Limpar estado ao abrir outra pasta.
- [x] Árvore de diretórios recursiva com expandir/colapsar.
- [x] Mostrar erros de leitura de pasta/arquivo no painel de saída.
- [x] Separar `main.rs` em módulos (`app`, `editor`, `fs`, `process`).
- [x] Primeiros testes unitários adicionais.
- [x] Abas para múltiplos arquivos abertos.

### Prioridade 2 — produtividade

- [x] Destaque de sintaxe (C/C++/Rust, tokenizer simples).
- [x] Busca/substituição no arquivo aberto.
- [x] Busca no projeto.
- [x] “Salvar como”, “Novo arquivo”, renomear/excluir.
- [x] Atalhos de teclado (abrir, salvar, executar, fechar aba).
- [x] Detectar alteração externa do arquivo antes de salvar.
- [x] Barra de status (linha/coluna, encoding, fim de linha).
- [x] Persistir última pasta/comandos.
- [x] Tema, tamanho de fonte e preferências.
- [x] Tratar arquivos não UTF-8 e binários com aviso claro.
- [x] Hook de pre-commit local com fmt, clippy e testes.

### Prioridade 3 — IDE de verdade

- [x] Integração com `clangd` (LSP): diagnósticos, completion, go-to-definition.
- [x] Integração DAP para debug via `gdb`/`lldb`.
- [x] Modelo de projeto/workspace com configurações de build salvas.
- [x] Terminal integrado com PTY, execução de programas e zoom por teclado.
- [x] Sistema de plugins.

---

## 9. Como compilar e rodar

Pré-requisitos: Rust instalado (`rustup`), ambiente gráfico (X11/Wayland) e as dependências de sistema do egui/eframe. Para os recursos de LSP, é necessário ter o `clangd` no `PATH` (Ubuntu: `sudo apt install clangd`). Para depuração, é necessário `gdb` com suporte a DAP (GDB 14+; `sudo apt install gdb`) ou `lldb-dap`/`lldb-vscode`.

```bash
cd ~/rustide

# desenvolvimento (recompila se necessário)
cargo run -p rustide-ui

# verificação rápida
cargo check --workspace
cargo clippy --workspace --all-targets
cargo fmt --all -- --check
cargo test --workspace

# build release
cargo build --release -p rustide-ui
```

O binário de desenvolvimento fica em `target/debug/rustide-ui`.

### Hook de pre-commit

O repositório versiona `.githooks/pre-commit`, que executa `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` e `cargo test --workspace`. Se qualquer etapa falhar, o commit é recusado.

Para ativar em um clone local:

```bash
git config core.hooksPath .githooks
```

### Sobre o `target/`

- `target/` é cache de compilação, não código-fonte.
- O projeto em si (sem `target/` e `.git/`) ocupa cerca de 165 KB.
- Para liberar espaço: `cargo clean` (remove ~4,0 GB; o próximo build demora mais).
- Para backups, copie apenas `crates/`, `Cargo.toml`, `Cargo.lock`, `README.md`, `PROGRESSO.md`, `RustIDE_melhorias.xlsx` e `.gitignore`.

---

## 10. Histórico

| Data | Marco |
|---|---|
| 30/11/2026 | Estrutura inicial do workspace, MVP e primeiro build do binário. |
| 02/12/2026 | Revisão do estado do projeto; decisão de manter Rust + egui; criação deste README detalhado. |
| 02/12/2026 | P0 concluído: rustfmt, git local (commit `0179aab`), binário recompilado e `.gitignore` revisado. |
| 02/12/2026 | M06 concluído: comandos assíncronos em thread separada, stdout/stderr em tempo real e 2 testes do runner. |
| 02/12/2026 | M07–M10 concluídos: Parar com grupo de processos, código de saída, stderr colorido, painel somente leitura com limite e botão Limpar. |
| 02/12/2026 | M11 concluído: indicador de arquivo modificado e confirmação ao trocar/abrir pasta/fechar com alterações não salvas. |
| 02/12/2026 | M12 concluído: limpeza de estado ao abrir outra pasta, incluindo interrupção de processo em execução. |
| 02/12/2026 | M13 concluído: árvore de diretórios recursiva com expandir/colapsar e carregamento preguiçoso. |
| 02/12/2026 | M14–M16 concluídos: erros de leitura visíveis, modularização em `app/editor/fs/process` e 7 testes. |
| 02/12/2026 | M17 concluído: abas para múltiplos arquivos abertos, cada um com estado de modificado. |
| 02/12/2026 | P2 concluído: destaque de sintaxe, busca no arquivo/projeto, barra de status, persistência, preferências, aviso para binários/não UTF-8 e hook de pre-commit. |
| 02/12/2026 | M29 concluído: integração com clangd via LSP (diagnósticos, completion com `Ctrl+Espaço` e ir para definição com `F12`). |
| 02/12/2026 | M31 concluído: compilação de projeto com detecção de CMake/Cargo/Meson/Make/Ninja, compilação de arquivo único, atalhos `Ctrl+B`/`Ctrl+Shift+B` e configurações de build nomeadas por pasta. |
| 02/12/2026 | M30 concluído: depuração via DAP com `gdb`/`lldb`, breakpoints (`F9`), execução passo a passo (`F5`/`F10`/`F11`), pilha de chamadas e inspeção de variáveis. |
| 02/12/2026 | M32 concluído: terminal integrado com PTY, execução de programas (`Ctrl+F5`), parser ANSI mínimo e zoom por `Ctrl++`/`Ctrl+-`. |
| 03/12/2026 | M33 concluído: sistema de plugins por manifesto JSON, menu Plugins, contexto por variáveis de ambiente e plugin de exemplo. |
| 02/12/2026 | Repositório publicado no GitHub em `git@github.com:usergabrielXXX/rustide.git`; branch `main` com tracking em `origin`. |

---

## 11. Decisões registradas

- **Manter Rust + egui** em vez de migrar para C++20 + Qt. A migração foi considerada, mas o projeto é pessoal e o MVP atual já cobre o essencial; o custo de reescrita não se justifica neste momento.
- **Publicação no GitHub habilitada em 02/12/2026.** O remote `origin` aponta para `git@github.com:usergabrielXXX/rustide.git`; a branch `main` está sincronizada. A decisão anterior de manter tudo apenas local foi revista a pedido do autor.
- **Git local inicializado em 02/12/2026**, branch `main`, com identidade local `Gabriel <gabriel@localhost>` (ajustável).
- **`target/` não faz parte do projeto:** é descartável e regenerável.
