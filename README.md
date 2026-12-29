# Explore your System

Monitor de sistema leve para a bandeja do Windows, escrito do zero em
**Rust + Win32**. Um executável só, sem instalador e sem frameworks: fica ao
lado do relógio mostrando CPU, memória, disco, rede e GPU, e abre uma janela
completa para investigar processos e o sistema.

> Projeto novo e pessoal, em desenvolvimento ativo. A interface nasce em
> português do Brasil e está traduzida para outros 72 idiomas (veja
> [Idiomas](#idiomas)).

## O que ele faz

- **Bandeja**: ícones de CPU, memória, disco, rede, GPU, sensores e clima, cada um com
  estilos (gráfico, barras, números, luzes) e cores à escolha; ao passar o
  mouse, um popup com o resumo do sistema. O ícone de disco sobe pela carga
  (o tempo que o disco passou ocupado, em leituras e em gravações), ou pela
  velocidade. Disco, rede e GPU deixam escolher o dispositivo a monitorar, e o
  ícone de sensores mostra um ou dois à sua escolha, entre todos os que o
  programa lê (temperaturas, ventoinhas, tensões, consumo…); pode haver
  vários deles, e cada fonte de sensores externos (o clima de uma cidade, o
  roteador…) tem um ícone só dela, que se liga e desliga à parte.
  O fundo dos ícones acompanha a cor da barra de tarefas, ou fica como você
  quiser: cor, opacidade, borda (também nos de números), cantos e contraste
  (Opções → Aparência, junto da opacidade e das cores do popup).
- **Processos**: árvore ou lista, mais de 100 colunas à escolha, filtros
  rápidos (com janela, usando CPU, GPU ou rede, tipo, usuário, empresa,
  plataforma, prioridade, integridade), opção de esconder os processos
  filho, prioridades (CPU, disco e memória), afinidade e modo de eficiência
  que podem valer para as próximas execuções,
  suspender e retomar, reiniciar, finalizar a árvore e uma mira que acha o
  dono de qualquer janela.
  O que for marcado como permanente vale toda vez que o programa abre, e fica
  numa lista para ver, trocar e remover. Um programa também pode avisar quando abre, quando
  fecha ou quando usa muito processador ou muita memória. Segurar Ctrl para a lista.
- **Performance e Rede**: gráficos desenhados com Direct2D (pela placa de
  vídeo, se você quiser) em área, linha ou barras, página montável com
  gráficos próprios (também de um disco, placa ou sensor só), de 1 minuto a 24
  horas, com o valor onde o mouse estiver, os números de agora e quem mais
  consome, tráfego por processo e escolha entre bytes ou bits por segundo. A página Rede traz a ficha
  inteira de cada placa (endereços, DHCP, DNS, rotas, vizinhos, Wi-Fi e rede
  celular, driver, o que ela faz pelo processador, contadores, configurações) e a
  do computador (alcance da Internet, proxy, redes conhecidas, uso de dados, nomes
  guardados, `hosts`, protocolos, ajustes do TCP, compartilhamentos, VPN, falhas).
  Se você ligar, também mede as respostas do roteador e do DNS e pergunta ao
  roteador o que ele sabe da Internet.
  Todo gráfico pode sair da página, e as divisórias se arrastam.
- **Uso por programa**: processador, memória, disco, rede e placa de vídeo de cada programa,
  agora e no passado: hora a hora, dia a dia e mês a mês, por um ano. Diz a parte de cada um
  no todo, quanto tempo ele ocupou o disco, quanto foi usado por alguém e se está gastando
  mais que de costume. Parando o mouse num pico da Performance, aparece quem mais
  consumia naquela hora. Fica só no seu computador, e se desliga em Opções → Histórico.
- **Sensores**: temperatura e saúde dos discos (NVMe e SMART, também atrás de
  adaptadores USB, de caixinhas de SSD e do RAID da Intel, e SAS), uso, consumo e frequência do
  processador, memória, o próprio Windows (processos, identificadores, conexões), uso e
  velocidade de cada disco e placa de rede, resposta do roteador e do DNS, sinal do
  Wi‑Fi e da rede celular, brilho da tela, refrigeração a água e fontes ligadas pelo USB (abaixo), zonas térmicas da placa-mãe, bateria (também a dos aparelhos
  Bluetooth, dos controles de jogo e dos sem fio da Logitech), GPU e os sensores de luz, clima e movimento que
  o aparelho tiver, com mínimo, média e máximo de cada um, em árvore: os discos juntos, as placas de vídeo juntas, e em cada
  um o tipo de medida, com as partes sob o todo (os núcleos sob o processador). Com o driver opcional PawnIO, também a temperatura de
  cada núcleo, as ventoinhas e as tensões (veja abaixo); na maioria dos
  notebooks, as ventoinhas vêm do firmware, sem driver. Cada sensor pode
  avisar no limite do fabricante, num valor seu (para cima ou para baixo) ou
  nos dois: clique na coluna "Seu limite". Qualquer um pode ir para a bandeja, para os
  gráficos próprios e, quantos quiser, para o popup
  (Opções → Popup, ou a coluna "No popup"). Grava as leituras em CSV. O
  que a máquina não informa aparece como "não informado".
- **Sensores externos**: o clima da sua cidade, aparelhos da rede por SNMP (roteador, nobreak,
  impressora, NAS), a casa inteligente por MQTT e qualquer endereço que responda em JSON, com
  tudo o que os outros sensores têm: limite, gráfico, bandeja, popup e CSV
  ([veja abaixo](#sensores-externos)).
- **Processador e placa-mãe**: nome, codinome, processo de fabricação, revisão e
  microcódigo do processador, frequência e multiplicador de agora, núcleos, caches,
  TLB, recursos e instruções, plano de energia e proteções contra ataques; fabricante,
  modelo e série da placa-mãe, do computador e do gabinete, chipset, BIOS,
  inicialização segura, TPM, slots, dispositivos na placa e cada dispositivo PCI com a
  conexão dele, suspensão e hibernação, erros de hardware e telas azuis que o Windows
  registrou; e a ficha de cada pente de memória: capacidade, tipo, fabricante,
  modelo, velocidade, ranks e tensão. Com o driver opcional, também TDP, turbo por
  núcleos em uso, os tempos da memória (CL, tRCD, tRP, tRAS…) e, se você permitir nas
  Opções, o chip SPD de cada pente: data de fabricação, chips, perfis XMP e EXPO e
  temperatura.
- **GPU e DirectX**: uso por motor, memória, processos que mais usam e
  sensores pelas bibliotecas dos fabricantes (NVIDIA, AMD e Intel): clocks,
  consumo, temperaturas e ventoinha. E a ficha da placa: chip, arquitetura,
  transistores, núcleos, barramento e tipo da memória, limites de consumo e de
  temperatura, conexão PCI Express, Resizable BAR, vídeo que ela decodifica e
  codifica, DirectX, Vulkan, OpenGL e OpenCL, a ficha de cada monitor e a NPU,
  onde houver.
- **Discos**: a ficha de cada um, como a das placas de vídeo: carga e velocidade
  de agora, saúde, temperatura e SMART, modelo, série e firmware, capacidade,
  setores lógico e físico, rotação e cache, partições e volumes (espaço livre,
  sistema de arquivos, alinhamento, BitLocker), conexão negociada (SATA, PCI
  Express ou USB), controladora e driver, recursos (TRIM, caches, senha,
  criptografia), estados de energia, estatísticas, erros anotados e autotestes. Só lê, e não
  acorda um disco parado: F5 faz isso.
- **Árvore em quase todas as listas**: módulos por empresa, conexões, janelas e
  arquivos por programa, serviços por estado e tipo de início, histórico por
  dia. Um nível só aparece quando junta mais de uma linha; recolhe e expande,
  lembra como ficou, se acha pelo filtro e vira lista corrida com Ctrl+T.
- **Sistema**: serviços (conta, DLL, dependências, gatilhos, falhas), drivers e
  todos os dispositivos, com os que estão com problema, quem cada driver atende, o tempo dele em
  interrupções e a memória do núcleo por etiqueta; conexões com o dono, o tráfego, o
  firewall, de quem é cada endereço da Internet e o que foi barrado; janelas, com os programas que há dentro de cada uma, quanto foram
  usadas e quem toma a frente; arquivos abertos e outros objetos; execuções automáticas, da chave
  Run às extensões do Explorer e dos navegadores e ao WMI; desinstaladores, inclusive da loja, com o último
  uso de cada programa; contas, grupos, sessões, histórico de entradas e mudanças nas contas; segurança (antivírus, firewall, acesso remoto, atualizações, certificados);
  quem impede o computador de dormir e o que pode acordá-lo; aviso quando algo novo passa a iniciar com o Windows;
  navegador WMI, informações do sistema, falhas e telas azuis, histórico de eventos, assinatura digital de
  cada arquivo e imagens do sistema (fotografa arquivos e registro e compara duas imagens, ou uma com o estado de agora).

## Requisitos

- Windows 7, 8, 8.1, 10 ou 11, de 32 ou de 64 bits. São dois executáveis:
  `exploreyoursystem.exe`, para o Windows de 64 bits, e
  `exploreyoursystem-32.exe`, para o de 32.
- O que cada Windows não oferece aparece como indisponível: o uso da GPU por
  processo pede o Windows 10, e a leitura direta pelo PawnIO pede o de 64 bits.
  Num Windows de 64 bits, a versão de 32 funciona, mas não vê tudo dos
  programas de 64: o programa avisa.
- Para o Windows 95, 98, Me, NT 4, 2000 e XP há um programa à parte, mais
  simples: `exploreyoursystem-classico.exe`
  (veja [Windows clássicos](#windows-clássicos-do-95-ao-xp)). Eles não têm as
  partes do sistema de que o principal depende (Direct2D, tarefas agendadas com
  privilégio, rastreamento do kernel).
- Roda como administrador: o Windows pede a confirmação uma vez, e depois
  uma tarefa agendada inicia o programa já elevado, sem novos avisos. Também
  funciona sem administrador, com menos dados.
- Para iniciar com o Windows, com ou sem administrador: Opções → Início. A
  própria caixa diz como o programa vai abrir. Numa conta que não é de
  administrador, o Windows pede a senha de um a cada vez.

## Windows clássicos, do 95 ao XP

`exploreyoursystem-classico.exe` é um arquivo só, de uns 6 MB, que não
precisa de instalação nem de biblioteca nenhuma além das do próprio Windows, e
foi feito para rodar a partir de um 486. Tem:

- ícones de CPU, memória, disco, rede, sensores e clima na bandeja, com estilos e cores à escolha,
  e popup com as linhas que você quiser;
- as páginas do programa principal que fazem sentido ali, em abas ou em árvore
  lateral: tarefas, processos, módulos, performance, uso por programa, rede, processador e placa-mãe, GPU e DirectX, discos, sensores,
  serviços, drivers, conexões, janelas, execuções automáticas, desinstaladores, usuários,
  arquivos abertos, informações e histórico;
- avisos de limite: cada sensor (CPU, memória, bateria, uso, espaço, temperatura e
  contagens de cada disco, tráfego de cada placa de rede, chip da placa-mãe) pode avisar ao passar de um valor ou cair abaixo dele, e o programa avisa
  sozinho de disco quente ou que prevê falhar;
- sensores externos: clima, SNMP, MQTT e endereços web com JSON, sem cifra;
- filtro, colunas à escolha, ordenação, lista salva em arquivo, os mesmos idiomas
  e, com o botão direito, as ações de cada item (finalizar, prioridade, serviços,
  propriedades…);
- uso só pelo teclado: Tab, setas, Ctrl+Tab para trocar de página e Shift+F10 para o
  menu do item.

O limite se define com um clique na coluna "Seu limite" da página Sensores, com
Enter, pelo botão direito ou em Opções → Sensores. O aviso vem se durar dez
segundos, no máximo a cada meia hora, num balão ao lado da bandeja (do próprio
programa, porque o 95, o 98 e o NT 4 não têm balões), mesmo com a janela fechada, e
fica no Histórico. Um clique nele leva ao sensor.

O que cada Windows não informa aparece como indisponível:

| | 95, 98 e Me | NT 4 | 2000 | XP |
|---|---|---|---|---|
| CPU total | sim | sim | sim | sim |
| CPU e usuário de cada processo | não | sim | sim | sim |
| Serviços | não existem | sim | sim | sim |
| Programa dono de cada conexão | não | não | não | sim |
| Partições de cada disco | não | sim | sim | sim |
| Tráfego de cada placa de rede | do 98 em diante | do SP4 em diante | sim | sim |
| Driver e contadores da placa de rede por dentro | só o driver | sim | sim | sim |
| Nomes guardados do DNS | não | não | sim | sim |
| Wi-Fi e redes por perto | não | não | conforme o driver | conforme o driver |
| Identificadores abertos | não | sim | sim | sim |
| Objetos de desenho e de janela | não | não | sim | sim |
| Conexões TCP estabelecidas e pacotes repetidos | do 98 em diante | do SP4 em diante | sim | sim |
| Compartilhamentos, quem está ligado e arquivos abertos | sim | sim | sim | sim |
| Carga de cada disco | não | com `diskperf -y`, sem o percentual | sim | sim |
| Zonas térmicas e bateria por dentro | não | não | sim | sim |
| Chip de sensores da placa-mãe | sim, com autorização | não | não | não |

O chip da placa-mãe (Winbond, ITE, LM78, ou o embutido em chipsets VIA e SiS) é lido
direto pelas portas do computador. Se outra placa usar as mesmas portas, ele pode
travar: por isso vem desligado, em Opções → Sensores, e a caixa avisa antes. Do NT em
diante, o Windows só deixa um driver fazer isso.

Nos Windows que só têm a página de código do país, um idioma de outra escrita
pode aparecer com interrogações: escolha um que combine com o Windows.

O código fica na pasta `classico`; como compilar está [abaixo](#compilar).

## Núcleos, ventoinhas e tensões (opcional)

A temperatura de cada núcleo e o chip de sensores da placa-mãe só se leem de
dentro do kernel, e o Windows só carrega driver assinado. Para isso o programa
usa o [PawnIO](https://pawnio.eu), assinado e de código aberto, e pode
instalá-lo para você: pergunta uma vez, na primeira partida como administrador,
e depois em Sensores → botão direito → "Leitura direta (PawnIO)…".

O instalador do driver e os módulos dele são baixados do GitHub do autor, numa
versão fixa, e só são usados se a soma SHA-256 conferir. A linha "Leitura
direta", no processador, diz se deu certo ou o motivo. Para remover o driver:
Aplicativos instalados → PawnIO.

| Onde | O que aparece |
| --- | --- |
| Memória | os tempos em uso, canal por canal: Intel do Core de 2ª geração em diante (menos Ice Lake) e AMD Ryzen |
| Pentes DDR3, DDR4 e DDR5 | o chip SPD e a temperatura; desligado de fábrica, com aviso ao ligar (Opções → Sensores) |
| Intel | cada núcleo (temperatura e tensão), o conjunto, consumo, limites do fabricante e o que está contendo a frequência |
| AMD Ryzen (família 17h em diante) | temperatura do processador e de cada bloco de núcleos, consumo de cada núcleo e do conjunto, tensão em parte dos modelos; a AMD não publica a temperatura de cada núcleo nem o limite |
| AMD de antes do Ryzen | temperatura do Athlon 64 ao FX e às APU, na escala da própria AMD, que não é a de graus exatos |
| Zhaoxin | temperatura do processador |
| Placa-mãe | ventoinhas (rotação e força enviada), tensões, temperaturas e tampa do gabinete aberta: chips Nuvoton e Winbond (W83627 a NCT6799, e os NCT6683 a NCT6687), ITE (IT8705 a IT87952) e Fintek (F71808 a F81968) |
| Placas de mesa da ASUS (cerca de 50 modelos: ROG, PRIME, ProArt, TUF e Pro WS) | temperaturas do VRM, do chipset, da água e das sondas, ventoinhas do VRM e do chipset, corrente e tensão do processador; desligado de fábrica, com aviso ao ligar (Opções → Sensores) |
| Dell de antes de 2020 | ventoinhas e temperaturas; desligado de fábrica, com aviso ao ligar (Opções → Sensores) |
| Mac com chip T2 | ventoinhas, temperaturas, consumo, tensões e correntes |

Notebooks não costumam ter esse chip: quem mede as ventoinhas é o firmware de
cada marca. O programa o lê pelo WMI, sem driver, mas como administrador, e
mostra tudo o que o modelo informar. Quando não há leitura, a linha da placa-mãe
diz o motivo na coluna "Detalhes".

| O que | Em quais |
| --- | --- |
| Rotação das ventoinhas | todas as marcas da tabela abaixo |
| Rotação máxima | Alienware, Dell G, Toshiba e Dynabook |
| Força das ventoinhas, em % | Acer Nitro e Predator, Alienware, Dell G, Clevo, Uniwill |
| Processador e GPU | quase todas; na Huawei e na Honor, só o processador |
| Outros pontos da placa | Alienware, Dell, Framework, Honor, Huawei, HP, Surface, ThinkPad; Clevo com três ventoinhas |
| Temperatura da bateria | Acer, Dell, Honor, Huawei |
| Corrente da bateria | medida na Dell e na Framework; nas outras, calculada pela potência e pela tensão que o Windows informa |
| Ciclos da bateria | Dell e Gigabyte, se o Windows não os informar |
| Tensões e correntes | placas de mesa da ASUS; HP empresarial, se o BIOS as publicar, e o consumo |
| Luminosidade | qualquer um com o sensor do brilho automático; Framework |

| Marca | Linhas |
| --- | --- |
| Acer | Nitro e Predator; nos demais, a temperatura da bateria |
| ASUS | ROG, TUF, Zenbook, Vivobook; placas de mesa X399, X470 e B450 das linhas PRIME, ROG STRIX, CROSSHAIR e ZENITH, com autorização (abaixo) |
| Apple | Mac com chip T2, com o driver PawnIO |
| Dell | Alienware e série G; os demais, de 2020 em diante; os mais antigos, com o driver PawnIO e autorização (abaixo) |
| Gigabyte | Aorus, Aero e Gaming |
| HP | Omen e Victus; linha empresarial (EliteBook, ProBook, ZBook e PCs) |
| Huawei e Honor | MateBook e MagicBook |
| Lenovo | Legion, LOQ e IdeaPad Gaming; ThinkPad, com o driver PawnIO |
| Microsoft | Surface com ventoinha |
| MSI | os de 2021 em diante |
| Razer | Blade de 2022 em diante |
| Toshiba e Dynabook | com o driver da marca, que vem com o notebook |
| Xiaomi | os que respondem pela interface da Tongfang |
| Clevo, Quanta, Tongfang e Uniwill | vendidos com muitas marcas (Avell, Casper, Hasee, TUXEDO, Vaio F15 e FH15, XMG…) |
| Framework | todos, com o driver PawnIO |

Nas placas de mesa da ASUS há um defeito em alguns BIOS (a PRIME X470-PRO é a
mais citada): consultar os sensores pode parar uma ventoinha, deixá-la no máximo
ou congelar uma temperatura. O programa avisa e só lê se você autorizar, a cada
10 segundos. Para desligar: Opções → Sensores.

Os Dell de antes de 2020 só respondem por uma interrupção do BIOS, que para o
computador inteiro por um instante. Em alguns modelos o som falha ou o mouse engasga:
o programa avisa, só lê se você autorizar e desiste se as respostas demorarem.

Nos Clevo não é preciso ter o programa de controle do fabricante, a não ser que o
BIOS não os identifique como tais. Os de 2020 em diante, e os vendidos por outras
marcas com o mesmo controlador (alguns Acer Aspire 7), respondem também pelo driver que vem com eles. Nos Samsung, LG e Fujitsu não se conhece um jeito de ler a
rotação a partir de um programa comum. Os Positivo Motion C e Vision C14 não têm
ventoinha.

Nem todo modelo de uma linha informa tudo, e as interfaces não são documentadas
pelos fabricantes: se o seu mostrar algo errado ou nada, abra uma issue com o
modelo e o texto da coluna "Detalhes".

Só lê: não muda rotação, tensão nem limite. Para desligar, Opções → Sensores.

### Aparelhos USB: água, fontes e sem fio

Vários mandam as medidas sozinhos, e aparecem sem ligar nada. Outros só respondem se
perguntados, o que é escrever neles: ligue em Opções → Sensores, "Perguntar aos aparelhos
USB", que avisa antes. Não use ao mesmo tempo que o programa do fabricante.

| Aparelho | Sem ligar nada | Com a opção |
| --- | --- | --- |
| Aquacomputer: AQUAERO, D5 NEXT, OCTO, QUADRO, FARBWERK, HIGH FLOW NEXT, LEAKSHIELD, AQUASTREAM, POWERADJUST | temperaturas, bombas, ventoinhas, vazão, pressão, qualidade da água | |
| NZXT Kraken X, Smart Device V2 e RGB & Fan Controller | temperatura do líquido, bomba, ventoinhas | acorda os que estão calados |
| NZXT Kraken Z, Kraken e Kraken Elite de 2023 | | temperatura do líquido, bomba e ventoinha |
| Corsair, fontes HXi e RMi | | consumo, tensão e corrente de cada saída, da tomada, temperaturas e ventoinha |
| Corsair Commander Pro | | temperaturas, ventoinhas e tensões |
| Gigabyte AORUS WATERFORCE e ASUS ROG RYUJIN II | | temperatura do líquido, bomba e ventoinhas |
| Logitech, mouses, teclados e fones sem fio | | carga da bateria |

## Sensores externos

O que está fora do computador entra na página Sensores e passa a ter mínimo, média,
máximo, limite com aviso, gráfico, bandeja, popup e CSV, como qualquer outro sensor.
O cadastro fica em Utilitários do sistema → Sensores externos (também no botão direito da página
Sensores e em Opções). O programa só lê, e nada sai do computador enquanto você não cadastra uma fonte.

| Fonte | O que traz |
|---|---|
| Clima | temperatura, sensação, umidade, chuva, vento, pressão, nuvens, índice ultravioleta, qualidade do ar, nascer e pôr do sol, e a previsão de três dias |
| SNMP (1 e 2c) | roteadores e switches (portas e tráfego), nobreaks de rede, impressoras (páginas e toner), NAS (temperatura e espaço), processador e memória; e qualquer número (OID) que você escrever |
| MQTT (3.1.1) | os tópicos que você marcar, com um valor só ou JSON; o programa nunca publica |
| Endereço web | uma página que responda em JSON, ou só com um número; com usuário e senha, ou chave de acesso |

O clima vem de serviços gratuitos e sem cadastro: [Open-Meteo.com](https://open-meteo.com/)
(dados sob a licença CC BY 4.0, gratuitos para uso não comercial), [wttr.in](https://wttr.in/),
[7Timer!](https://www.7timer.info/) e, na Alemanha, [Bright Sky](https://brightsky.dev/). Escreva a
cidade, ou marque "Onde este computador está" para usar a localização do Windows (do Windows 7 em
diante, com ela ligada nas Configurações). Para o serviço vai só a posição, arredondada para perto de
um quilômetro, no máximo a cada 15 minutos.

As senhas ficam cifradas pelo Windows e só se abrem neste computador. A comunidade do SNMP e o MQTT sem TLS viajam
abertos: use-os dentro de casa. Nos Windows clássicos nada disso tem cifra (nem o clima, nem o endereço web), porque
esses Windows não conhecem a que os servidores de hoje aceitam; no 95, no 98, no Me e no NT 4 a senha também fica
legível no arquivo de configurações, e a caixa avisa.

## Idiomas

O programa abre no idioma do Windows. Para escolher outro: Opções → Geral →
Idioma, ou Exibir → Idioma; a troca vale na hora. Números e datas seguem o
formato regional do Windows.

Português (Brasil), Afrikaans, Azərbaycanca, Bahasa Indonesia, Bahasa Melayu,
Bosanski, Català, Čeština, Dansk, Deutsch, Eesti, English, Español, Filipino,
Français, Gaeilge, Hrvatski, Íslenska, Italiano, Kiswahili, Kreyòl ayisyen,
Latviešu, Lietuvių, Lëtzebuergesch, Magyar, Malti, Nederlands, Norsk (bokmål),
Oʻzbekcha, Polski, Română, Shqip, Slovenčina, Slovenščina, Soomaali, Srpski
(latinica), Suomi, Svenska, Tiếng Việt, Türkmençe, Türkçe, Ελληνικά,
Беларуская, Български, Кыргызча, Македонски, Монгол, Русский, Српски, Тоҷикӣ,
Українська, Қазақша, Հայերեն, עברית, اردو, العربية, فارسی, پښتو, नेपाली,
हिन्दी, বাংলা, தமிழ், සිංහල, ไทย, ລາວ, မြန်မာ, ქართული, አማርኛ, ខ្មែរ, 日本語,
简体中文, 繁體中文, 한국어.

As traduções foram feitas por computador e ainda não passaram por falantes de
cada idioma: espere escorregões, sobretudo nos menos difundidos e nos termos
técnicos. Nos idiomas escritos da direita para a esquerda o texto aparece
certo, mas a janela continua arrumada da esquerda para a direita. O que chega
pronto do Windows (nomes de serviços, eventos, mensagens de erro) vem no idioma
do Windows.

Para corrigir ou completar um idioma, edite o arquivo dele em
[`idiomas/`](idiomas) com um editor de texto ou de `.po` (`msgid` é o texto em
português, `msgstr` a tradução) e envie a mudança. O que ficar vazio aparece em
inglês. Para começar um novo:

```
python3 tools/idiomas.py novo xx "Nome do idioma"
python3 tools/idiomas.py
```

A segunda linha confere os arquivos e diz quanto falta em cada um.

## Compilar

Os executáveis prontos estão em
[Releases](https://github.com/Challado/ExploreYourSystem/releases). Para compilar
você mesmo, num Windows 10 ou 11 de 64 bits:

1. Instale as [Ferramentas de Build do Visual Studio](https://visualstudio.microsoft.com/pt-br/visual-cpp-build-tools/)
   com a carga "Desenvolvimento para desktop com C++".
2. Instale o [Rust](https://rustup.rs), 1.98 ou mais novo (`rustup update` atualiza).
3. Baixe o código e entre na pasta, no Prompt de Comando:

```
git clone https://github.com/Challado/ExploreYourSystem
cd ExploreYourSystem
```

O jeito curto, para o seu próprio Windows 10 ou 11:

```
cargo build --release
```

O executável fica em `target\release\exploreyoursystem.exe`.

### Como os do release: do Windows 7 em diante, 64 e 32 bits

O Rust não traz pronta a biblioteca padrão para o Windows 7: ela é compilada junto,
e por isso a variável `RUSTC_BOOTSTRAP`. Com `crt-static` o executável não depende
do runtime do C++; o outro ajuste tira uma função que só existe do Windows 8 em
diante.

```
rustup component add rust-src
set RUSTC_BOOTSTRAP=1
set RUSTFLAGS=-C target-feature=+crt-static --cfg windows_slim_errors
cargo build --release -Zbuild-std=std,panic_abort --target x86_64-win7-windows-msvc
cargo build --release -Zbuild-std=std,panic_abort --target i686-win7-windows-msvc
```

| Versão | Onde fica |
| --- | --- |
| 64 bits | `target\x86_64-win7-windows-msvc\release\exploreyoursystem.exe` |
| 32 bits | `target\i686-win7-windows-msvc\release\exploreyoursystem.exe` |

### O programa dos Windows clássicos (95 ao XP)

Não precisa do Visual Studio para o programa em si. Use uma janela nova do Prompt, sem o
`RUSTFLAGS` de cima:

```
rustup component add rust-src
cd classico
set RUSTC_BOOTSTRAP=1
cargo build --release
```

O executável sai em
`classico\target\i486-pc-windows95\release\exploreyoursystem-classico.exe`.

### Testes

Na pasta do projeto, numa janela nova do Prompt:

```
rustup target add i686-pc-windows-msvc
cargo test
cargo test --target i686-pc-windows-msvc
cargo test --manifest-path classico\Cargo.toml --target i686-pc-windows-msvc
python tools\idiomas.py
```

A última linha confere as traduções e pede o Python 3.

### Trocar o que está aberto

O Windows não deixa gravar por cima de um executável em uso: feche o programa pela
bandeja (Sair) antes de copiar o novo. Ao abrir uma versão nova de outra pasta, ela
fecha a que estiver aberta e fica no lugar.

### Publicação automática

Enviar código ao `main` não compila nada: o GitHub só trabalha quando alguém pede, em
Actions → "Compilar e publicar" → Run workflow. Aí ele compila as três versões, roda
os testes e abre cada uma num Windows de verdade
([publicar.yml](.github/workflows/publicar.yml)). Se a versão do `Cargo.toml` ainda
não tem release, ele é criado com os executáveis, as somas SHA-256 e a seção daquela
versão no [NOVIDADES.md](NOVIDADES.md). Para publicar uma versão nova:

1. mude `version` no `Cargo.toml` e no `classico\Cargo.toml`;
2. rode `cargo update -w` nas duas pastas, que atualiza os `Cargo.lock`;
3. escreva a seção da versão no `NOVIDADES.md`;
4. envie ao `main` e, com a versão pronta, peça em Run workflow.

Há duas caixas ali: uma só compila e testa, sem publicar; a outra troca os
executáveis de um release que já existe.

## Configurações

As preferências ficam em `%APPDATA%\ExploreYourSystem\config.ini`. Para usar como
programa portátil, crie um `exploreyoursystem.ini` vazio ao lado do executável: a
partir daí as preferências são gravadas nele. O programa dos Windows
clássicos usa `classico.ini` na mesma pasta (ou, sem ela, a pasta do Windows), e
`exploreyoursystem-classico.ini` ao lado dele para ser portátil.

Toda escolha é gravada na hora, inclusive o lugar da janela, as larguras e a
ordem das colunas e a ordenação de cada lista. Se o arquivo não puder ser
gravado, o programa avisa.

## Licença

MIT. Veja [LICENSE](LICENSE).

## English

Explore your System is a lightweight Windows system monitor that lives in the
notification area, written from scratch in Rust and plain Win32 (single
executable, no installer, no frameworks), for Windows 7 to 11, 32 and 64-bit. It features a process tree with
over 100 optional columns and quick filters, performance and network graphs
drawn with Direct2D (optionally on the GPU), per-process network traffic,
GPU sensors through vendor libraries (NVAPI, ADL, IGCL), disk temperature and
health (NVMe, SMART), battery and CPU power sensors, per-core temperatures,
fans and voltages through the optional PawnIO driver, fan speeds from the
firmware of most laptop brands (Acer, ASUS, Dell, HP, Lenovo, MSI…), water cooling and
power supplies connected over USB (Aquacomputer, NZXT, Corsair…), manufacturer and custom
limit alerts for every sensor, external sensors (weather for any city, SNMP, MQTT and JSON web
addresses) with a weather icon in the tray, services, drivers,
connections, autoruns, a WMI browser, system snapshots and more.

The user interface is available in 73 languages and follows the Windows
language by default (Options → General → Language). The translations were made
by computer and have not been reviewed by native speakers yet; corrections to
the files in [`idiomas/`](idiomas) are welcome.

Licensed under the MIT License.
