# Novidades

O que mudou em cada versão, da mais nova para a mais antiga. A seção de uma versão
é o texto do release dela.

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
- Windows clássicos: a mesma página, no que cada um informa, do 95 ao XP

**Corrigido**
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
