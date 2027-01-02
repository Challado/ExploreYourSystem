# Novidades

O que mudou em cada versão, da mais nova para a mais antiga. A seção de uma versão
é o texto do release dela.

## 0.18.2

**Novo**
- Uma linha com vários itens não os mostra mais espremidos entre vírgulas: a linha diz quantos são ("4 itens") e cada um vem embaixo,
  na sua própria linha, com um tracinho
  - em Sensores, Rede, Processador e placa-mãe, GPU, Discos, Informações e Segurança, as listas de até 8 itens já aparecem abertas; a
    seta recolhe, e a escolha fica guardada
  - nas listas de muitas colunas (Serviços, Drivers, Conexões, Módulos e as outras) elas começam recolhidas, com o texto inteiro na
    célula; a seta da linha as abre
  - nos Detalhes de um processo, os campos com vários itens também vêm um embaixo do outro
  - filtrar, ordenar e copiar continuam usando o texto inteiro
- Sensores, "Já foi contido por": ao lado de cada motivo, quantas vezes o programa o viu começar desde que foi aberto
- Sensores, placa de vídeo: ganhou o mesmo "Já foi contido por", com a conta
- Windows clássicos: os mesmos itens um embaixo do outro nas páginas de item e valor e, das outras listas, nos Detalhes da linha

## 0.18.1

**Corrigido**
- Processos: 96 colunas não obedeciam à ordenação. A seta aparecia no título, mas a lista continuava em ordem alfabética. Eram as que
  tratam do arquivo do programa, das proteções, do disco de verdade, dos picos, da GPU por tarefa, das conexões e janelas abertas, dos
  serviços e de quem iniciou o processo
- Todas as listas: horas e dias sem o ano ("20:13", "28/12 05:00") seguem o tempo; endereços em hexadecimal, o valor; "Núcleo 2" vem
  antes de "Núcleo 10", e a versão 10.0.9 antes da 10.0.22; e palavra com acento não vai mais para depois do Z
- Windows clássicos: a mesma ordem para os textos

## 0.18.0

**Novo**
- Uso por programa passou de 12 para 63 colunas:
  - agora: processador, memória, disco, rede e placa de vídeo que cada programa usa neste instante, atualizados a cada dois segundos,
    e a parte que é dele no tempo em que o disco está ocupado
  - a parte de cada um no todo (processador, memória, disco, rede), quanto ele ocupou o disco e em que recurso ele mais pesa
  - disco de verdade, separado do que saiu da memória: lido, gravado, média, maior taxa e a hora dela, operações e falhas graves
  - placa de vídeo (média, maior uso, memória), NPU, memória média, maior taxa de rede, trocas de contexto, tempo privilegiado,
    máximo de threads e de identificadores, e a energia estimada
  - uso pela pessoa: tempo com a janela em uso, com alguém mexendo, vezes em uso, vezes aberto, cópias ao mesmo tempo, e o tempo
    tocando som ou com a câmera, o microfone e a localização
  - o processador frente ao costume do próprio programa, e observações: visto pela primeira vez há pouco, usando bem mais que de
    costume, memória muito acima da média
  - empresa, descrição, PID, desde quando e até quando foi visto
- Períodos novos: últimas 24 horas e mês a mês, com 13 meses guardados (eram 31 dias). As horas guardadas passaram a 48. O que já
  estava guardado continua valendo
- "Todos os programas", no alto de cada período: o total do computador naquele tempo
- "Uso hora a hora, dia a dia e mês a mês", com dois cliques ou no botão direito: a história de um programa só. O botão direito também
  alcança o processo, quando ele está aberto
- Filtros novos: abertos agora, usados por alguém, os que usaram a placa de vídeo, só com observações, por recurso em que mais pesam e
  por empresa
- Performance: parando o mouse num pico do gráfico da GPU, aparece quem mais a usava, como já era nos outros
- Windows clássicos: os mesmos períodos, 34 colunas novas e a história do programa nos detalhes dele. Rede, placa de vídeo, som, câmera
  e energia de cada programa esses Windows não contam

## 0.17.0

**Novo**
- Execuções automáticas passou a mostrar também o que não está na pasta Inicializar nem na chave Run, em dezenas de lugares novos:
  - os serviços e os drivers que partem com o Windows, com o tipo de inicialização no botão direito
  - as tarefas agendadas que o próprio Agendador não mostra, e as transferências que rodam um programa ao terminar
  - o programa que o fabricante guardou no BIOS, e os arquivos que o Windows vai trocar ou apagar na próxima partida
  - variáveis de ambiente que carregam código, por onde passa o tráfego da rede, criptografia, idiomas e teclados, acessibilidade,
    imagens, som, sessão remota, limpeza de disco, relatório de erros, pastas de inicialização do Office e os programas com que as
    extensões do navegador conversam
- 18 colunas novas:
  - observações: o que merece atenção em cada item (outras contas podem trocar o arquivo, está numa pasta temporária, é iniciado
    também por outro item, pede administrador e por isso não abre no logon)
  - quanto cada um atrasou a partida, segundo o próprio Windows, e quanto tempo depois do logon ele abriu
  - quando foi visto pela primeira vez, onde está registrado, de onde o arquivo foi baixado, quem mais pode trocá-lo e o último uso
  - do processo que está aberto agora: quando iniciou, a memória e o tempo de CPU
  - do arquivo: tamanho, criação, arquitetura, proteções, versão mínima do Windows e modo de compatibilidade
- Criar um item: "Novo item na inicialização" (em "Utilitários do sistema" e no botão direito) põe um programa para abrir com o
  Windows, pela chave Run, por um atalho ou por uma tarefa agendada, para uma conta ou para todas
- "Abrir com atraso", no botão direito: o programa espera alguns segundos depois do logon, e o item antigo fica desativado, sem ser
  apagado. "Abrir junto com o Windows", no menu de cada processo, já preenche a caixa
- Filtros novos: só com observações, só as novas desta semana, só as que atrasaram a partida e as abertas a outras contas ou vindas
  da Internet
- O aviso de algo novo no início do Windows cobre também os serviços e os drivers
- Windows clássicos: os mesmos assuntos (os que existem lá), 13 colunas, a caixa do item novo, "Abrir junto com o Windows", ativar e
  desativar sem apagar, e executar agora. Esperar depois do logon não há: o Agendador desses Windows não sabe fazer isso

**Corrigido**
- Execuções automáticas: no filtro "Onde", vários nomes saíam em português em qualquer idioma

## 0.16.0

**Novo**
- Quem está prendendo um arquivo, e como soltá-lo. A caixa "Quem está usando" recebe um arquivo, uma pasta ou uma unidade inteira (o
  pen drive que o Windows não deixa remover) e mostra todos os programas que estão com ele, também os que só o carregaram na memória ou
  o têm como pasta atual. Dali se resolve, do mais educado ao mais bruto: pedir que o programa feche, fechar só o identificador,
  finalizar o processo ou finalizar todos. Processo essencial para o Windows não é finalizado; serviço é parado, não derrubado
- A caixa abre por "Utilitários do sistema", pelo botão direito em toda linha que tenha um arquivo e, se você quiser, pelo botão direito
  do Explorer: a opção "Mostrar "Quem está usando" no menu do Explorer" vem desligada
- Arquivos abertos: as mesmas ações no botão direito, direto na linha. Finalizar o processo já existia, mas dentro de um submenu
- Arquivos abertos ganhou 23 colunas:
  - o bloqueio (ninguém mais consegue abrir, os outros só leem, não conseguem gravar, não dá para apagar) e quem bloqueia
  - quem mais está com o mesmo arquivo, e quantas cópias do identificador existem
  - como foi aberto (some ao ser fechado, grava direto no disco, partes travadas) e as marcas do identificador
  - o arquivo: nome, extensão, unidade, atributos, criação, último acesso, espaço em disco e quantos nomes ele tem
  - o programa: empresa, descrição, usuário, nível de integridade, linha de comando, caminho, serviços e assinatura
- A página se divide por assunto: arquivos e pastas, arquivos mapeados na memória, dispositivos, pipes, abertos por outros
  computadores (pelas pastas compartilhadas, e dá para fechar) e outros objetos
- Filtros novos em Arquivos abertos: só os presos, só em mais de um programa, sem os da Microsoft, bloqueio, unidade,
  empresa e usuário
- Detalhes de um processo: a aba dos identificadores mostra também a situação, o tamanho, as cópias e as marcas
- Windows clássicos: as mesmas colunas (menos o nível de integridade, que lá não existe), a caixa, as ações e o item do Explorer.
  No 95, no 98 e no Me o Windows diz que o arquivo está aberto, mas não em qual programa

**Corrigido**
- Windows clássicos: escolher a prioridade "Tempo real" no menu do processo não fazia nada

## 0.15.0

**Novo**
- Janelas e Tarefas ganharam 23 colunas, e Janelas se divide por assunto: à mostra, em outra área de trabalho, ocultas e as que só
  recebem mensagens. As colunas:
  - de quem ela é de verdade: os programas com janelas dentro dela (um aplicativo da Loja aparece dentro da moldura do Windows), o
    módulo que a desenha, a empresa, a descrição, o usuário, o nível de integridade, a linha de comando, o caminho e a assinatura
  - se ela responde: em quanto tempo o programa atende
  - quando e quanto foi usada: em uso pela última vez, tempo em uso e vezes em uso, desde que o monitor abriu
  - onde está: a ordem na tela, a camada, a área interna, o tamanho à vista, a escala da tela e a área de trabalho à parte, das que
    alguns programas criam e não se veem
  - o controle que recebe o que se digita, o idioma do teclado e a tecla de atalho
- Histórico: as janelas que abrem, fecham e passam para a frente, com quem perdeu a vez e quanto tempo cada uma ficou aberta. É como se
  descobre quem rouba o teclado no meio da digitação ou pisca na tela e some. Vem desligado; liga-se em Opções, aba "Histórico"
- Botão direito numa janela: mostrar onde ela está, com uma moldura em volta por um instante, trazer para dentro da tela a que ficou
  fora dos monitores e passar para o outro monitor
- Filtros novos em Janelas e Tarefas: não respondendo, monitor, área de trabalho virtual, empresa, usuário e assinatura
- Observações novas de cada janela: com um menu aberto, sendo movida, com contorno próprio
- Detalhes de um processo: a aba "Janelas" tem as mesmas colunas
- Windows clássicos: Tarefas ganhou 32 colunas e Janelas 19, com os mesmos assuntos, o mesmo Histórico e as mesmas ações, além de sempre
  no topo e, no 2000 e no XP, a opacidade

## 0.14.0

**Novo**
- Conexões ganhou 25 colunas e se divide por assunto: conexões abertas, portas em escuta, portas presas sem conexão (do Windows 8
  em diante), tentativas barradas pelo firewall e portas separadas pelo Windows. As colunas:
  - com quem se fala: o alcance (este computador, rede local, Internet), o programa do outro lado quando ele está neste
    computador e o endereço físico de quem está na rede
  - de quem é cada endereço da Internet: a empresa, o país do registro e a rede. Vem desligado, porque pergunta a uma tabela
    pública, e avisa antes de ligar, no menu da lista ou em Opções
  - quem está por trás de uma porta do Windows: o serviço RPC, o programa que atende pelo HTTP do Windows e os endereços que ele
    registrou
  - por que uma conexão está lenta: o que segura o envio (o próprio programa, a rede ou quem recebe), a banda estimada, os bytes
    repetidos, as esperas esgotadas, a variação da demora, a janela e o maior pacote. É a mesma opção que já media a demora
  - ajustes do TCP, descrição do programa, para quantos destinos diferentes ele fala e observações
- O que o firewall barrou: o programa, a porta, de onde vinha, a regra, quantas vezes e quando foi a última
- Portas que nenhum programa consegue abrir, porque um serviço ou um administrador as separou: é o motivo mais comum de um
  servidor não iniciar com a porta livre
- Filtros novos em Conexões: assunto, alcance, dono do endereço e país. As opções da página estão também no menu da lista
- Detalhes de um processo: as conexões dele mostram o alcance, o dono do endereço e o programa do outro lado
- Opções tem a aba "Rede", com a unidade do tráfego, as medidas e o que se pergunta à rede, que antes ficavam em "Geral"
- Windows clássicos: Conexões ganhou 14 colunas e os mesmos assuntos, com as conexões IPv6 do XP, o serviço RPC, o que o firewall do
  XP faria com cada porta e o que ele barrou, e as portas separadas

**Corrigido**
- A coluna com a placa de rede de uma conexão saía em outros idiomas com o nome de uma placa de circuito

## 0.13.0

**Novo**
- Drivers ganhou 40 colunas. As mais úteis já aparecem, e as outras se ligam com o botão direito no cabeçalho da lista:
  - de cada driver: o modelo (KMDF, WDM, NDIS, minifiltro…), que dispositivos o usam, o pacote de onde veio, quando foi
    compilado, a versão mínima do Windows, as proteções do arquivo e se a integridade da memória o recusaria, com o motivo
  - quanto do processador cada driver gasta em interrupções, quantas por segundo e a mais demorada: é o que mostra quem faz
    o som picotar e o jogo engasgar (do Windows 8 em diante)
  - de cada dispositivo: barramento, onde está, velocidade da conexão, a que está ligado, de quem precisa, filtros, pilha de drivers,
    identificadores, versão do firmware, o que ele aceita, como se retira, se o Windows pode desligá-lo para poupar energia
    e quando foi visto pela primeira e pela última vez
- Memória do núcleo por etiqueta: quanto os drivers e o Windows pedem, quanto cresceu desde que o programa abriu e que drivers
  usam cada etiqueta. É por aí que se acha um driver que vaza memória
- Falhas que o Windows anotou de cada driver e de cada dispositivo: o que não carregou, o que não iniciou e o que foi barrado
- Filtros novos em Drivers: modelo, barramento, com falhas registradas, recusados pela integridade da memória
- Serviços: quando o arquivo foi compilado, a versão mínima do Windows, as proteções, o nome original e os direitos autorais;
  Módulos: a versão mínima do Windows
- Windows clássicos: Drivers mostra também os dispositivos, os que têm problema, os pacotes instalados, os filtros de cada classe e
  a memória do núcleo por etiqueta, com 24 colunas novas; Serviços e Módulos ganharam as suas

## 0.12.0

**Novo**
- Um ícone na bandeja para cada fonte de sensores externos: o clima de uma cidade num, o tráfego do roteador em outro, a
  casa em outro, cada um com o seu estilo, as suas cores e um ou dois sensores à sua escolha. No automático, o clima mostra
  o céu e a temperatura; o roteador, o que recebe e o que envia; os outros, os dois primeiros sensores marcados
- Cada um desses ícones liga e desliga sozinho, no cadastro da fonte, na lista de Sensores externos, no menu do ícone e em
  Opções, e quem o esconde continua com a fonte na página Sensores. Deixar de consultar a fonte é outra escolha, que tira também o ícone
- A dica e o menu do ícone são os da fonte dele, e o menu abre o cadastro dela
- O popup separa os sensores externos pelo nome da fonte, e você escolhe quais fontes aparecem nele
- Mais de um ícone de sensores do computador: "Acrescentar outro ícone de sensores", no menu ou em Opções, ou "Mostrar num
  ícone só dele", com o botão direito num sensor
- A lista de Sensores externos diz onde cada fonte aparece
- Quem já usava o ícone de clima continua com ele, no mesmo estilo e nas mesmas cores: ele vira o da primeira fonte. As outras
  ganham o seu
- Windows clássicos: tudo isso, e o ícone de sensores do computador, que faltava

## 0.11.0

**Novo**
- Sensores externos (menu Utilitários do sistema, botão direito em Sensores e Opções): o que está fora do computador
  entra na página Sensores e ganha tudo o que os outros têm: mínimo, média e máximo, limite com aviso, gráfico, bandeja,
  popup, barra de status e gravação em CSV. Só leitura, e nada é consultado enquanto você não cadastra:
  - clima: temperatura, sensação térmica, umidade, chuva, vento, índice ultravioleta, qualidade do ar e a previsão de
    hoje e dos próximos dias, na cidade que você escrever ou, do Windows 7 em diante, onde o Windows disser que o computador está.
    São quatro serviços gratuitos e sem cadastro (Open-Meteo, wttr.in, 7Timer! e, na Alemanha, Bright Sky); no automático,
    se um não responde, vai o seguinte
  - SNMP: roteador, nobreak de rede, impressora, NAS. "Procurar o que há" lista o que o aparelho informa, e um
    número (OID) também pode ser posto à mão
  - MQTT: a casa inteligente. O programa escuta os tópicos que você marcar e nunca publica
  - endereço web que responda em JSON ou só com um número
  - cada sensor aceita outro nome, outra medida e uma conta (multiplicar e somar)
- Ícone de clima na bandeja, com o desenho do céu e a temperatura, ou com os dois sensores externos que você escolher,
  nos mesmos estilos, cores e fundos dos outros
- Serviços ganhou 17 colunas, que também estão nos Detalhes: uso ao vivo (processador, memória, disco, threads), portas em
  escuta e conexões, regras do firewall, quem mais pode iniciar, parar ou trocar o arquivo, variáveis de ambiente,
  quem instalou, última mudança de estado e outras
- Serviços: filtros "Dependência com problema", "Abertos a outras contas" e "Escutando na rede"; os Detalhes dizem qual
  dependência não existe ou está desativada
- Drivers: quem mais pode iniciar, parar ou trocar o arquivo, e quem instalou
- Windows clássicos: os sensores externos (sem cifra, que esses Windows não têm), o ícone de clima, 16 dessas colunas em
  Serviços e 5 em Drivers

**Corrigido**
- Ícones com números: letras como A, B, K e h saíam em branco
- A dica dos ícones da bandeja não corta mais a última informação no meio
- O programa podia fechar sozinho logo ao abrir a janela, mais na versão de 32 bits: o Windows descarregava uma
  biblioteca dele enquanto ainda se lia o ícone de um arquivo
- Windows clássicos: ao fechar uma caixa aberta por outra, o teclado volta para onde estava

## 0.10.0

**Novo**
- Processos ganhou 28 colunas, que também são campos dos Detalhes (botão direito no título ▸ escolher):
  - o que o processo é e como está: tipo, estado (com o que está terminando e o que o Windows congelou), onde roda
    (Windows, Linux ou isolado pela virtualização), processos filhos, janelas abertas, módulos carregados e código de saída
  - o arquivo: se ainda é o mesmo que foi aberto, se foi trocado (por uma atualização, por exemplo) ou apagado; a
    permissão que o programa pede; para quais Windows foi feito; a versão mínima; se aceita caminhos longos
  - uso: porcentagem da RAM, pico de uso de CPU e há quanto tempo não usa a CPU
  - placa de vídeo: memória comprometida e o uso em 3D, em vídeo (decodificação e codificação), em cálculos e em cópias
  - segurança: conta com restrições e mais quatro proteções do Windows
- Prioridade na placa de vídeo, no menu Prioridade de cada processo, com escolha permanente como as outras
- Windows clássicos: nove dessas colunas, as que esses Windows sabem responder

## 0.9.2

**Novo**
- Remover uma coluna ficou direto: botão direito no título dela ▸ Remover a coluna. A lista com todas as colunas
  continua logo abaixo, no mesmo menu, agora com "Restaurar o padrão"
- As colunas escolhidas em Processos são gravadas na hora, e não só ao fechar a janela

**Corrigido**
- Removida a coluna pela qual a lista estava ordenada, a lista volta à ordem de costume
- Windows clássicos: o botão direito no título de uma coluna podia não abrir o menu
- Informações adicionais: em "Quem impede" a suspensão, pedidos iguais aparecem numa linha só, com quantos são

## 0.9.1

**Novo**
- Performance: qualquer gráfico pode ser removido (no × do gráfico ou no botão direito), até a página ficar vazia, e
  volta por "O que esta página mostra…" ou "Restaurar a página padrão"
- Rede: você escolhe quais partes a página mostra (gráficos do total, um gráfico por placa, lista de dados)
- As divisórias se arrastam: a dos gráficos da Rede, a da árvore lateral e a do painel de informações do arquivo.
  Dois cliques numa delas, ou Exibir ▸ Restaurar o tamanho das divisórias, as devolvem ao lugar. O painel de
  informações, quando aumentado, mostra também datas, nome original e direitos autorais
- O filtro vale na página inteira: na Rede, também nos gráficos; na Performance, acha o gráfico pelo nome
- Sensores: o nome de cada dispositivo aparece em destaque, na página e nas caixas; o mesmo em Discos, GPU,
  Processador e placa-mãe e Rede
- Restaurar tudo ao padrão (menu Principal e Opções): você marca o que volta a ser como no primeiro uso, e as
  escolhas de antes ficam guardadas num arquivo ao lado
- Ícones da bandeja: a dica que aparece ao parar o mouse pode ser desligada, e o popup também
- Uso por programa, página nova: quanto cada programa usou de processador, memória, disco e rede, hora a hora e
  dia a dia, no último mês, mesmo com a janela fechada
- Performance e Rede: parando o mouse num pico do gráfico, aparece qual programa mais consumia naquela hora
- Avisos por programa: quando abre, quando fecha, quando usa muito processador ou muita memória (botão direito do
  processo ▸ Avisar quando…). E um aviso quando algo novo passa a iniciar com o Windows
- Informações adicionais: quem impede o computador de dormir, os despertadores marcados e os aparelhos que podem
  acordá-lo, com a opção de permitir ou proibir cada um
- Processos: colunas "CPU com os filhos" e "Mem usada com os filhos"
- Segurar a tecla Ctrl para a lista, para ler ou clicar com calma
- Windows clássicos: tudo isso também, menos o que diz respeito à suspensão, que eles não informam

**Corrigido**
- Discos: a leitura direta (BypassIO) aparecia como "Não" em qualquer disco
- Execuções automáticas: as extensões que já vêm dentro do navegador apareciam como "Arquivo não encontrado"
- Sensores: o mínimo da frequência efetiva começava em 0 MHz

## 0.9.0

**Novo**
- Performance: escolha do período dos gráficos (de 1 minuto a 24 horas), com o valor, a média e o maior de cada
  curva onde o mouse estiver
- Performance, seções novas: números de agora (e um comando para copiá-los), quem mais consome processador,
  memória, discos, rede e placa de vídeo, frequência do processador, tempo do Windows e dos drivers, ritmo do
  Windows, processos, threads e identificadores, composição da memória, resposta e velocidade dos discos, rede e NPU
- Performance, gráficos personalizados: tempo por operação, fila e operações de cada disco
- Detalhes do processo, aba Gráficos: processador, memória, leituras e gravações, disco, rede, GPU e memória da GPU,
  no último minuto, hora e dia, com o valor onde o mouse estiver. E três abas novas: Janelas, Conexões e Processos
  abertos por ele
- Processos, colunas novas: câmera, microfone e localização em uso, som, placa e motor da GPU, NPU, de onde o arquivo
  foi baixado, modo de compatibilidade, conexões e portas, SHA-256, .NET, proteções e limites do trabalho
- Threads: o que cada uma espera, trocas de contexto, ciclos, afinidade e modo de eficiência
- Arquivos abertos: portas seriais, dispositivos, arquivos mapeados, apagados mas ainda abertos, e quem está na outra
  ponta de cada pipe
- Janelas e Tarefas: área de trabalho virtual, escala, tela cheia, o que o estilo diz e as janelas de dentro
- Serviços e Drivers: processador e memória de cada serviço, quando o tipo de início mudou, modo de segurança, caminho
  sem aspas, energia do aparelho e se ele pode acordar o computador
- Execuções automáticas: extensões dos navegadores, impacto na partida, o que já está em execução, comandos do menu de
  contexto, itens desligados pelo msconfig, perfis do PowerShell e outros pontos de partida
- Desinstaladores: usado pela última vez, vezes em que foi aberto, tamanho da pasta, desinstalador que não existe mais
- Usuários: mudanças nas contas, sessões remotas, horários e computadores permitidos, PIN e regras de senha
- Conexões: sentido, programa, empresa, usuário, linha de comando e assinatura
- Segurança: atualizações à espera, programas barrados pelo antivírus, controle de aplicativos, execução automática e
  quem usou câmera, microfone e localização
- Informações adicionais: versões anteriores do Windows, ambiente de recuperação, idiomas instalados, conta de
  trabalho, lixeira, programas usando o som
- Histórico: tudo numa lista só, por dia, com atualizações, instalações, falta de memória, ameaças, erros de disco e de
  vídeo, e os programas usados antes de o monitor abrir
- Navegador WMI: consultas escritas por você (só de leitura)
- Imagens do sistema: comparar com o estado de agora sem gravar outra, e mais lugares conferidos
- GPU: NPU como uma placa própria, toque e caneta, perfil de cor, enlace DisplayPort e taxa variável em uso (NVIDIA),
  1% mais lentos e tempo médio de quadro
- Processador e placa-mãe: mais projetos de processador, tipo de cada núcleo, USB4 e Thunderbolt, tipo do pente,
  programa do BIOS que o Windows roda (WPBT)
- Discos: leitura direta (BypassIO), arquivo por trás de um disco virtual, memória emprestada ao SSD, cartões SD
- Rede: rádio e aparelhos Bluetooth, caminhos do SMB Multichannel
- Popup: a lista de processos pode ser por processador, memória, disco, rede ou GPU
- Barra de status: você escolhe os campos, entre 26 (botão direito na barra, menu Exibir ou Opções)
- Windows clássicos: página Arquivos abertos; Performance com as mesmas novidades, no que cada versão informa, mais
  temperaturas e um gráfico para qualquer sensor; colunas novas em processos, serviços, janelas, conexões e tarefas;
  segurança, histórico do Windows, mudanças nas contas, fila de impressão, e a escolha do popup e da barra de status

**Corrigido**
- Depois de o computador dormir, o tempo parado aparece em branco nos gráficos, em vez de sumir
- Módulos de um processo de 32 bits: hora, motivo e referências vinham em branco
- Threads: a coluna de CPU não dizia de que era a porcentagem; agora são duas
- Serviços: faltavam drivers e grupos em "Dele dependem", e tarefas mensais perdiam o mês
- Usuários: "Medir o tamanho da pasta" mudava uma opção de Conexões em vez de medir
- Opções: a caixa dos aparelhos USB e a de abrir maximizado se confundiam
- Segurança: o acesso de desconhecidos, a assinatura das pastas compartilhadas e o acesso controlado a pastas podiam
  dizer o contrário do que valia

## 0.8.0

**Novo**
- Sensores, refrigeração a água e fontes ligadas pelo USB: temperatura do líquido, bombas, ventoinhas,
  vazão, pressão, consumo, tensões e correntes dos aparelhos da Aquacomputer, NZXT, Corsair, Gigabyte e
  ASUS. Os que falam sozinhos aparecem sem ligar nada; os que só respondem se perguntados, com a opção
  "Perguntar aos aparelhos USB" (Opções, aba Sensores)
- Sensores: carga dos mouses, teclados e fones sem fio da Logitech, com a mesma opção
- Sensores, placas de mesa da ASUS: temperaturas do VRM, do chipset, da água e das sondas, ventoinhas do VRM
  e do chipset, corrente e tensão do processador em cerca de 50 modelos. Com o driver PawnIO e a autorização
  em Opções, aba Sensores
- Sensores e Discos: SSD NVMe dentro de caixinhas USB e discos atrás do RAID da Intel, com temperatura e saúde
- Sensores, o próprio Windows: processos, threads, identificadores, objetos de desenho e de janela, conexões
  TCP, pacotes repetidos, relógio e tempo ligado
- Sensores, processador e memória: o núcleo mais ocupado, a frequência mais alta, o uso contando a frequência,
  RAM disponível, o maior uso da swap, memória comprimida e com defeito
- Sensores, discos e rede: total lido e gravado, espaço livre, velocidade do enlace, pacotes por segundo, total
  recebido e enviado, e a resposta do roteador e do DNS (se as respostas da rede estiverem ligadas)
- Sensores, GPU: o que passa pelo PCI Express e a energia gasta pelas NVIDIA, agora como números, com
  gráfico e limite
- Sensores, notebook: brilho da tela, de onde vem a energia, carregador fraco e economia de bateria
- Windows clássicos: os mesmos dados do Windows, da memória, dos discos e da rede, no que cada versão informa

**Corrigido**
- A carga da bateria aparecia, em outros idiomas, com a palavra que se usa para a carga de trabalho de um disco

## 0.7.0

**Novo**
- Rede: a página passa a mostrar tudo o que o Windows, o driver e o rádio informam, em árvore:
  cada placa com os seus assuntos e, no fim, "Este computador". Os gráficos continuam no alto
- Rede, em cada placa: endereços IPv4 e IPv6 com máscara, prazo, origem e para que servem;
  gateway, DHCP e prazos da concessão; servidores e sufixos de DNS; rotas, vizinhos e grupos;
  uso do enlace, fila, picos e médias; pacotes por tipo, erros e descartes
- Rede, a placa por dentro: driver, versão do NDIS, conexão com a placa-mãe, energia, trabalho
  que ela faz pelo processador (LSO, RSC, RSS, somas), filas, SR-IOV, RDMA, contadores
  próprios, as configurações do driver e os itens ligados a ela
- Rede sem fio: padrão, canal, largura, segurança, força do sinal, ponto de acesso (fabricante,
  modelo, ocupação do canal, aparelhos ligados), falhas e repetições, redes por perto, redes
  salvas e o ponto de acesso deste computador. Rede celular: operadora, tecnologia, chip, sinal
- Rede, no computador: alcance da Internet e o que a impede (página de entrada, franquia),
  tipo de cada rede, proxy, redes conhecidas, uso de dados por dia e por programa, nomes
  guardados, arquivos `hosts` e `lmhosts`, DNS cifrado, contadores dos protocolos, ajustes do
  TCP, quem está no meio do tráfego (Winsock), compartilhamentos, quem está ligado a eles,
  VPN e discagem, e as falhas do registro de eventos
- Respostas da rede: tempo, variação e perda até o roteador e os servidores de nomes, e o que o
  roteador diz da Internet (endereço público, velocidade, portas abertas). Vem desligado,
  porque manda pacotes: Opções, aba Geral, ou o botão direito na página Rede
- Conexões: serviço ou módulo dono, desde quando está aberta, tráfego e pacotes repetidos de cada uma,
  o que a porta costuma ser e se o firewall a deixa ser alcançada de fora. O nome do destino vem com
  as respostas da rede; a demora de cada conexão TCP, com uma opção própria (Opções, aba Geral)
- Processos: assinatura digital e quem assinou, serviços que hospeda, versão, pacote da loja, doze
  proteções, arquitetura, leitura e gravação reais no disco, picos e limites de identificadores,
  "Essencial para o Windows" (com outra pergunta antes de finalizar) e mais: tudo coluna à escolha.
  Nos Detalhes, abas de Segurança, Memória, Identificadores e Variáveis de ambiente; nas threads, nome,
  estado, o que cada uma espera e a pilha de chamadas
- Módulos e Arquivos abertos: versão, arquitetura, proteções, motivo e hora da carga, os já
  descarregados; acesso, tamanho e posição de cada arquivo, e os outros objetos por trás de um botão
- Serviços: conta, DLL, dependências nos dois sentidos, gatilhos, ação em caso de falha, último código
  de saída em palavras, falhas registradas e quem mais pode alterá-lo
- Drivers: todos os dispositivos do computador por tipo, os que estão com problema e por quê, filtros
  de disco e de classe, pacotes de driver e drivers carregados sem serviço
- Janelas e Tarefas: situação, tamanho, monitor, área de trabalho virtual, opacidade, proteção contra
  captura, dona e filhas; as ocultas, por trás de um botão
- Usuários: contas, grupos e membros, perfis, logons, histórico de entradas e tentativas que falharam,
  regras de senha e direitos
- Execuções automáticas: mais de trinta lugares novos (extensões do Explorer, aplicativos da loja, WMI,
  provedores de credencial, monitores de impressão, Office…), arquivo que falta, última e próxima
  execução das tarefas e o resultado em palavras
- Desinstaladores: data, tamanho, pasta, para quem, origem, aplicativos da loja e componentes ocultos
- Segurança: Centro de Segurança, Defender, regras do firewall, acesso remoto, scripts, auditoria,
  Windows Update e certificados raiz acrescentados, com o filtro "Só o que pede atenção"
- Informações adicionais: ativação, relógio, arquivos de paginação, partida, falhas de programas,
  telas azuis, pontos de restauração, som, impressoras, componentes, programas padrão e máquinas virtuais
- Histórico: o que o Windows registrou em 30 dias (partidas, desligamentos, suspensões, telas azuis,
  falhas), serviços, aparelhos USB, e até o programa que abre e fecha num instante
- Discos: nota de saúde com o motivo, vida estimada, gravado por dia, erros que o Windows anotou,
  unidades ópticas, espaços de armazenamento, BitLocker por dentro, área escondida (HPA) e cópias de sombra
- GPU: quadros por segundo do programa na frente e o quadro mais lento; ponto mais quente e memória das
  NVIDIA, Radeon antigas, chips da GeForce 7 em diante e da Radeon HD 2000 em diante, tempo contido por motivo, planos de sobreposição e
  a ficha completa de cada monitor. Horas e firmware do monitor, com uma opção (Opções, aba Sensores)
- Processador e placa-mãe: frequência efetiva, limites de consumo com o tempo de cada um, o que contém
  cada núcleo, tempos secundários da memória, pentes DDR e DDR2, dispositivos USB em árvore, recursos
  reservados, início e energia, UEFI, falhas registradas e mais proteções
- Sensores: nobreak por USB, medidor de consumo da máquina, erros de hardware, mais de uma dúzia de contadores
  de memória e do sistema, todos com limite, aviso, popup, bandeja, gráfico e CSV
- Comparação de imagens: diz de que valor para que valor o registro mudou
- Windows clássicos: a mesma página Rede, no que cada um informa, do 95 ao XP; uma página nova, "GPU e
  DirectX"; "Detalhes…" em todas as páginas; mais colunas em processos, serviços, drivers, conexões, janelas e
  módulos; sessões, contas, impressoras, falhas, som e portas; modo de transferência, SMART e erros dos
  discos; conflitos entre dispositivos e o valor médio de cada sensor

**Corrigido**
- Serviços hospedados pelo `svchost` apareciam todos como sendo da Microsoft
- Defender, integridade da memória e firewall podiam aparecer ligados sem estar
- HDR aparecia ligado em monitor comum com gerenciamento automático de cores
- Computadores com mais de 64 processadores lógicos: só o primeiro grupo era contado
- Programa de 32 bits num Windows de 64: ficha e ícone vinham do arquivo errado do sistema
- Tamanhos, tempos e datas de todas as listas ordenam pelo valor, não pelo texto
- Tarefas agendadas com várias ações mostravam só a primeira
- Tarefas de outra área de trabalho virtual não apareciam
- Bloquear uma extensão do Explorer valia só para os programas de 64 bits
- Horas de uso dos discos que contam em minutos
- Windows clássicos: tempo ligado depois de 49 dias, número de núcleos dos processadores mais novos e
  o gráfico de disco, que somava as cópias pela rede
- Outros idiomas: algumas palavras soltas (nas páginas Discos e GPU, nos sensores e na pergunta
  de desinstalar dos Windows clássicos) apareciam em português

## 0.6.0

**Novo**
- Sensores: tudo o que o programa mede entra ali, com mínimo, média, máximo, limite e
  aviso: uso do processador, de cada núcleo e do tempo de drivers e interrupções, tempo
  em repouso, memória, swap, cada disco (uso, velocidade, resposta, fila, espaço usado
  de cada unidade) e cada placa de rede (tráfego, uso do enlace, erros, descartes)
- Sensores: núcleo mais quente, média dos núcleos, frequência do anel, o que está contendo
  a frequência e há quanto, energia gasta desde que o programa abriu, e a força enviada a
  cada ventoinha pela placa-mãe
- Sensores: sinal, canal e velocidade do Wi‑Fi e da rede celular; carga de aparelhos
  Bluetooth e de controles de jogo; luz, temperatura, umidade, pressão, presença, posição e
  movimento, nos aparelhos que têm esses sensores
- Sensores: saúde dos discos SAS e SCSI, mais números dos NVMe e SATA (reduções por calor,
  vida útil, erros) e mais dados da bateria (tempo até a carga cheia, energia guardada)
- Leitura direta: AMD de antes do Ryzen (Athlon 64, Phenom, FX, APU), processadores Zhaoxin,
  Mac com chip T2, e muito mais chips de placa-mãe da Nuvoton, Winbond, ITE e Fintek
- Computadores Dell de antes de 2020: ventoinhas e temperaturas. Vem desligado, porque em
  alguns modelos pode dar engasgos: Opções, aba Sensores
- Windows clássicos: as mesmas novidades, no que a época permite. No 95, 98 e Me, também o
  chip de sensores da placa-mãe, se você autorizar; no 2000 e no XP, as zonas térmicas e a
  bateria por dentro

**Corrigido**
- Placas de vídeo por software (máquinas virtuais): o limite de memória saía errado
- Windows clássicos: nos Windows mais novos, as camadas de rede do próprio sistema
  apareciam como se fossem outras placas, e o tráfego era somado mais de uma vez

## 0.5.1

**Corrigido**
- Processadores AMD: MDS, MMIO e outras falhas que são só da Intel apareciam como "Sem
  proteção"; agora aparecem como "Não afetado"
- AMD do Zen 5 em diante: o TLB de segundo nível aparecia 32 vezes menor do que é
- Dentro de uma máquina virtual, as proteções não pedem mais para atualizar o BIOS

## 0.5.0

**Novo**
- Memória: os tempos em uso (CL, tRCD, tRP, tRAS, tRC, tCWL, tRFC, tREFI, CR), a marcha
  e a velocidade de cada canal, pelo driver opcional, em Intel e AMD
- Memória: o chip SPD de cada pente, com data de fabricação, fabricante dos chips,
  perfis JEDEC, XMP e EXPO e a temperatura do pente, que entra também nos sensores e nos
  avisos. Vem desligado: Opções, aba Sensores
- Memória: quanto fica reservado para o hardware, cache do Windows, memória
  comprometida, classe do pente (PC4-25600) e mais dados de cada um
- Processador: TDP, limite de consumo, temperatura máxima, frequência mínima, turbo por
  núcleos em uso e frequência do anel (com o driver); microcódigo do BIOS, contador de
  tempo, TLB, chiplets, núcleos desligados no BIOS, quem divide cada cache, tempo em
  repouso, núcleos estacionados e preferidos; mais recursos e 35 instruções
- Processador: o plano de energia e o que ele manda fazer (turbo, EPP, limites)
- Processador: proteções contra Meltdown, Spectre, MDS e outras falhas, segurança por
  virtualização, integridade da memória, Credential Guard, DEP e proteção de DMA
- Placa-mãe: os sensores dela, todos os dispositivos PCI com a conexão de cada um, os
  dispositivos soldados na placa, quem está em cada slot, chip de sensores, gabinete,
  UUID, patrimônio, fonte, o que ligou o computador e textos do fabricante
- BIOS: tempo ao ligar, senhas, idioma, tabelas ACPI, isolamento de dispositivos (VT-d,
  AMD-Vi), licença do Windows, certificados da inicialização segura, e como o computador
  suspende, hiberna, inicia rápido e acorda em hora marcada
- Placa-mãe: erros de hardware, telas azuis e desligamentos inesperados que o Windows
  registrou, com a data do último
- Windows clássicos: as mesmas novidades, no que a época permite

**Corrigido**
- Neerlandês: "Hibernar" tinha o mesmo nome de "Suspender" no menu

## 0.4.1

**Corrigido**
- Processador: a revisão do microcódigo não aparece quando o processador não a informa,
  e um Windows dentro de uma máquina virtual do Hyper-V é apresentado como tal
- GPU: uma placa que não está no barramento PCI não mostra mais um endereço sem sentido

## 0.4.0

**Novo**
- Seção Processador e placa-mãe: nome, codinome, processo de fabricação, revisão e
  microcódigo do processador, frequência e multiplicador de agora, temperaturas e
  consumo, núcleos, caches, recursos e instruções; placa-mãe, computador, chipset,
  BIOS, inicialização segura, TPM, slots e conectores; memória instalada, canais e a
  ficha de cada pente
- A mesma seção no programa dos Windows clássicos, com os processadores e as placas
  daquela época, do 486 em diante
- GPU: chip, arquitetura, processo de fabricação, transistores, núcleos, unidades de
  textura e de saída, barramento, tipo e largura de banda da memória, clocks base e
  turbo, limites de consumo e de temperatura, conexão PCI Express, Resizable BAR,
  fabricante da placa e do BIOS de vídeo e travamentos registrados pelo Windows
- GPU: formatos de vídeo que a placa decodifica e codifica, Vulkan, OpenGL e OpenCL,
  e mais recursos do Direct3D 12
- Monitores: fabricante, série, ano, tamanho, resolução nativa, densidade,
  frequências aceitas, taxa variável, HDR e cores que cada um aceita
- Mais sensores das placas NVIDIA, AMD e Intel, com o que cada uma informa:
  codificador e decodificador de vídeo, conexão PCI Express, energia gasta, força de
  cada ventoinha, tensões, correntes e temperaturas por parte

## 0.3.1

**Corrigido**
- Sensores não somem mais ao fechar e abrir o programa: a placa de vídeo dedicada de
  um notebook é lida ao abrir, mesmo parada, e um sensor que ainda não respondeu (um
  disco parado, um driver que demora) continua nas listas, no lugar dele
- Uma falha logo depois do logon não deixa mais uma placa ou um disco sem sensores
  até o programa ser reaberto
- Placas Intel: os sensores são pedidos do jeito que o driver exige, com mais dados,
  e a placa que não os informa aparece com o uso, a memória, os motores e o clock

**Novo**
- Placas de vídeo em Sensores: uso total, memória e cada motor, estado de desempenho
  e o que segura o clock; "em repouso" quando está desligada para economizar energia
- Discos: registro de erros, temperaturas extremas, duração dos autotestes, tempo e
  quantidade de leituras e de gravações, total desde que o Windows ligou, arquivos de
  paginação e de hibernação, identificadores, ajustes de energia e de calor

## 0.3.0

**Novo**
- Seção Discos, com a ficha completa de cada disco: carga e velocidade de agora,
  saúde, temperatura, identificação, tamanho e setores, partições e volumes (com
  espaço livre, BitLocker e alinhamento), conexão, controladora e driver, recursos
  (TRIM, caches, senha, criptografia), energia, estatísticas, autotestes e SMART
- A mesma seção no programa dos Windows clássicos, com o que cada um deles informa
- Um disco parado não é acordado para isso: F5 o acorda e lê o que falta

## 0.2.0

**Novo**
- Versão de 32 bits, e as duas abrem do Windows 7 ao 11
- Programa separado para o Windows 95, 98, Me, NT 4, 2000 e XP, com gráficos,
  sensores do disco e avisos de limite
- Ventoinhas e temperaturas da maioria dos notebooks (Acer, ASUS, Dell, Gigabyte,
  HP, Huawei, Honor, Lenovo, MSI, Razer, Surface, Toshiba, Xiaomi, Clevo…) e das
  placas de mesa da ASUS, estas com autorização
- Coluna "Seu limite" nos sensores: um clique define o aviso
- O popup mostra os sensores que você escolher, no lado da tela que preferir
- Lista das escolhas permanentes (prioridade, afinidade e modos de cada programa)

**Mais organizado**
- O que é do mesmo assunto fica sob um nó só: discos, placas de vídeo e sensores;
  serviços, conexões e módulos por estado, programa e empresa
- As colunas de Processos e os campos de Detalhes se escolhem por assunto, e as
  séries dos gráficos também
- Módulos de um processo por pasta, escolhas permanentes por programa
- Aparência (fundo, borda, cores e opacidade) numa aba só das Opções

## 0.1.0

Primeira versão pública.
