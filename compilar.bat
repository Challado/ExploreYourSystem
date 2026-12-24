@echo off
rem Compila o Explore your System em release.
rem As opcoes ficam em compilar.ini (criado na primeira vez a partir de
rem compilar.exemplo.ini). Na linha de comando da para ligar algumas:
rem   compilar.bat atualizar teste release
rem Saem dois executaveis: exploreyoursystem.exe (Windows de 64 bits) e
rem exploreyoursystem-32.exe (Windows de 32 bits), do Windows 7 em diante; e a
rem versao para o Windows 95 ao XP, exploreyoursystem-classico.exe.
setlocal EnableExtensions EnableDelayedExpansion
chcp 65001 >nul
rem Pasta de onde foi chamado: caminhos relativos da linha de comando partem dela.
set "ORIGEM=%CD%"
rem O próprio script, guardado antes de ler os parâmetros: o "shift" também
rem desloca o %0, e depois dele o %~f0 já não é este arquivo.
set "SCRIPT=%~f0"
cd /d "%~dp0"
title Compilando o Explore your System

rem --- Opções: padrão, depois compilar.ini, depois a linha de comando --------
set "CFG_atualizar=0"
set "CFG_testes=0"
set "CFG_saida="
set "CFG_release=0"
set "CFG_repo="
set "CFG_tag="
set "CFG_rascunho=0"
set "CFG_previa=0"
set "CFG_abrir=1"
set "CFG_bits=ambos"
set "CFG_windows7=1"
set "CFG_classico=1"
set "DESTINO_EXE="

if not exist "compilar.ini" if exist "compilar.exemplo.ini" (
    copy /y "compilar.exemplo.ini" "compilar.ini" >nul
    echo Criei o compilar.ini com as opções padrão: edite-o para escolher a
    echo pasta de saída e o release do GitHub.
    echo.
)
if exist "compilar.ini" (
    for /f "usebackq eol=; tokens=1,* delims==" %%A in ("compilar.ini") do (
        set "CHAVE=%%A"
        set "CHAVE=!CHAVE: =!"
        set "VALOR=%%B"
        call :aparar
        if defined CHAVE if not "!CHAVE:~0,1!"=="#" if not "!CHAVE:~0,1!"=="[" set "CFG_!CHAVE!=!VALOR!"
    )
)

set "REPASSE="
:argumentos
if "%~1"=="" goto argumentos_fim
set "ARG=%~1"
if "!ARG!"=="/?" goto ajuda
if /i "!ARG!"=="ajuda" goto ajuda
rem Pasta de saída: saida C:\pasta (ou saida=C:\pasta, que o cmd separa em
rem dois), -o C:\pasta, "saida=C:\pasta" entre aspas, ou só o caminho.
if /i "!ARG!"=="saida" goto arg_saida
if /i "!ARG!"=="-o" goto arg_saida
if /i "!ARG:~0,6!"=="saida=" (
    set "CFG_saida=!ARG:~6!"
    goto arg_saida_feito
)
if not "!ARG:\=!"=="!ARG!" (
    set "CFG_saida=!ARG!"
    goto arg_saida_feito
)
if /i "!ARG!"=="atualizar" (
    set "CFG_atualizar=1"
    shift
    goto argumentos
)
set "REPASSE=!REPASSE! !ARG!"
if /i "!ARG!"=="--ja-atualizado" set "CFG_atualizar=0"
if /i "!ARG!"=="teste" set "CFG_testes=1"
if /i "!ARG!"=="testes" set "CFG_testes=1"
if /i "!ARG!"=="release" set "CFG_release=1"
if /i "!ARG!"=="semrelease" set "CFG_release=0"
if /i "!ARG!"=="abrir" set "CFG_abrir=1"
if /i "!ARG!"=="naoabrir" set "CFG_abrir=0"
if "!ARG!"=="64" set "CFG_bits=64"
if "!ARG!"=="32" set "CFG_bits=32"
if /i "!ARG!"=="ambos" set "CFG_bits=ambos"
if /i "!ARG!"=="classico" set "CFG_classico=1"
if /i "!ARG!"=="semclassico" set "CFG_classico=0"
set "CONHECIDO="
for %%K in (--ja-atualizado teste testes release semrelease abrir naoabrir 64 32 ambos classico semclassico) do if /i "!ARG!"=="%%K" set "CONHECIDO=1"
if not defined CONHECIDO echo Aviso: parâmetro desconhecido "!ARG!", ignorado. Para a pasta de saída: saida !ARG!
shift
goto argumentos

:arg_saida
if "%~2"=="" (
    echo Falta a pasta depois de "!ARG!". Exemplo: compilar.bat saida C:\Ferramentas\ExploreYourSystem
    goto falha
)
set "CFG_saida=%~2"
shift
:arg_saida_feito
rem Vale a pasta de onde o compilar.bat foi chamado, não a do projeto.
pushd "!ORIGEM!"
for %%P in ("!CFG_saida!") do set "CFG_saida=%%~fP"
popd
if "!CFG_saida:~-1!"=="\" set "CFG_saida=!CFG_saida:~0,-1!"
set "REPASSE=!REPASSE! "saida=!CFG_saida!""
shift
goto argumentos
:argumentos_fim
call :normalizar atualizar testes release rascunho previa abrir windows7 classico
set "LISTA=64 32"
if "!CFG_bits!"=="64" set "LISTA=64"
if "!CFG_bits!"=="32" set "LISTA=32"

rem --- Ferramentas -------------------------------------------------------------
where cargo >nul 2>nul
if errorlevel 1 (
    echo O cargo não foi encontrado. Instale o Rust por https://rustup.rs
    echo e as Ferramentas de Build do Visual Studio ^(carga "Desenvolvimento para desktop com C++"^).
    goto falha
)

if "!CFG_atualizar!"=="1" (
    where git >nul 2>nul
    if errorlevel 1 (
        echo O git não foi encontrado: não dá para atualizar o código.
        goto falha
    )
    echo Atualizando o código...
    git pull --ff-only
    if errorlevel 1 (
        echo.
        echo O git pull falhou ^(mudanças locais ou ramo divergente^). Nada foi compilado.
        goto falha
    )
    echo.
    rem O pull pode ter trocado este arquivo, e o cmd lê o .bat aos poucos:
    rem recomeça do início, sem atualizar de novo (sem "call", não volta para cá).
    "!SCRIPT!" !REPASSE! --ja-atualizado
)

rem Onde o cargo põe o executável (pode ser outra pasta, por .cargo\config.toml)
rem e a versão do Cargo.toml.
set "ALVO="
set "VERSAO="
for /f "usebackq tokens=1,* delims=|" %%A in (`powershell -NoProfile -Command "$m = cargo metadata --format-version 1 --no-deps 2>$null | ConvertFrom-Json; $m.target_directory + '|' + $m.packages[0].version"`) do (
    set "ALVO=%%A"
    set "VERSAO=%%B"
)
if not defined ALVO set "ALVO=%~dp0target"
if not defined VERSAO set "VERSAO=0.0.0"
set "PRONTOS=!ALVO!\release"

rem --- Compilação --------------------------------------------------------------
rem O runtime do C++ vai dentro do executável (crt-static): sem isso, num Windows
rem sem ele o programa nem abre. O outro ajuste tira uma função que só existe
rem do Windows 8 em diante.
set "RUSTFLAGS=!RUSTFLAGS! -C target-feature=+crt-static --cfg windows_slim_errors"
where rustup >nul 2>nul
if errorlevel 1 (set "RUSTUP=") else (set "RUSTUP=1")
if "!CFG_windows7!"=="1" if not defined RUSTUP (
    echo Aviso: sem o rustup não dá para compilar para o Windows 7 e o 8; estes
    echo executáveis pedem o Windows 10.
    set "CFG_windows7=0"
)
if "!CFG_windows7!"=="1" (
    rem O código da biblioteca padrão do Rust, para recompilá-la para o Windows 7.
    rustup component add rust-src >nul 2>nul
    if errorlevel 1 (
        echo Aviso: não deu para baixar o código da biblioteca padrão do Rust; estes
        echo executáveis pedem o Windows 10.
        set "CFG_windows7=0"
    )
)
set "FEITOS="
for %%B in (%LISTA%) do (
    call :compilar %%B
    if errorlevel 1 (
        echo.
        echo A compilação falhou. Os executáveis anteriores foram mantidos.
        echo Se o erro fala de link.exe, faltam as Ferramentas de Build do Visual Studio ^(C++^).
        goto falha
    )
)

rem A dos Windows clássicos é um programa à parte: se ela falhar, as outras seguem.
if "!CFG_classico!"=="1" call :compilar_classico

if "!CFG_testes!"=="1" (
    for %%B in (%LISTA%) do (
        echo.
        echo Rodando os testes de %%B bits...
        call :alvo_comum %%B
        cargo test --target !ALVO_RUST!
        if errorlevel 1 (
            echo.
            echo Algum teste falhou. Nada foi copiado nem publicado.
            goto falha
        )
    )
    if defined FEITO_classico (
        call :testar_classico
        if errorlevel 1 (
            echo.
            echo Algum teste falhou. Nada foi copiado nem publicado.
            goto falha
        )
    )
)

rem --- Os executáveis prontos ----------------------------------------------------
rem Ficam juntos em target\release. Um que esteja aberto dali é tirado do
rem caminho: o Windows deixa renomear um executável em uso.
set "AINDA_ABERTO="
set "ARQUIVOS="
echo.
for %%B in (%LISTA%) do (
    call :copiar %%B "!PRONTOS!"
    if errorlevel 1 goto falha
    call :pronto %%B
)
if defined FEITO_classico (
    call :copiar classico "!PRONTOS!"
    if errorlevel 1 goto falha
    call :pronto classico
)
for /f "delims=" %%H in ('git log -1 --format^=%%h 2^>nul') do echo Commit: %%H ^(o mesmo que aparece em Ajuda, Sobre^)

rem --- Pasta de saída ----------------------------------------------------------
if defined CFG_saida (
    call :copiar_saida
    if errorlevel 1 goto falha
)

rem --- Release do GitHub -------------------------------------------------------
if "!CFG_release!"=="1" (
    call :publicar
    if errorlevel 1 goto falha
)

rem --- Abrir a versão nova ------------------------------------------------------
rem Ela fecha a que estiver aberta (de qualquer pasta) e fica no lugar; se a
rem tarefa de administrador apontar para outro executável, o Windows pede a
rem confirmação uma vez e a tarefa passa a abrir este.
rem Dos dois, o que combina com este Windows.
set "ABRIR=64"
if /i "%PROCESSOR_ARCHITECTURE%"=="x86" if not defined PROCESSOR_ARCHITEW6432 set "ABRIR=32"
if not defined EXE_!ABRIR! set "ABRIR=!LISTA!"
call :nome !ABRIR!
set "NOVO=!PRONTOS!\!NOME!"
if defined DESTINO_EXE set "NOVO=!DESTINO_EXE!\!NOME!"
if "!CFG_abrir!"=="1" (
    echo.
    echo Abrindo a versão nova: !NOVO!
    echo Se houver um Explore your System aberto, ela o fecha e assume o lugar dele.
    echo Se o Windows pedir confirmação, aceite: sem ela a versão antiga continua aberta.
    start "" "!NOVO!"
) else if defined AINDA_ABERTO (
    echo.
    echo O Explore your System que está aberto ainda é a versão anterior.
    echo Feche-o pela bandeja ^(Sair^) e abra de novo, ou rode com "abrir".
)
set "CODIGO=0"
goto fim


rem ==============================================================================

:copiar_saida
rem Aceita variáveis de ambiente no caminho (ex.: %USERPROFILE%\Ferramentas).
call set "DESTINO=%CFG_saida%"
if "!DESTINO:~-1!"=="\" set "DESTINO=!DESTINO:~0,-1!"
if not exist "!DESTINO!\" mkdir "!DESTINO!" >nul 2>nul
if not exist "!DESTINO!\" (
    echo.
    echo Não deu para criar a pasta de saída: !DESTINO!
    echo Pasta protegida ^(como Arquivos de Programas^) pede o compilar.bat como administrador.
    exit /b 1
)
set "DESTINO_EXE=!DESTINO!"
for %%B in (%LISTA%) do (
    call :copiar %%B "!DESTINO!"
    if errorlevel 1 exit /b 1
    call :copiado %%B
)
if defined FEITO_classico (
    call :copiar classico "!DESTINO!"
    if errorlevel 1 exit /b 1
    call :copiado classico
)
exit /b 0


:nome
rem O nome do executável de %1 bits (ou "classico"), em NOME.
set "NOME=exploreyoursystem.exe"
if "%~1"=="32" set "NOME=exploreyoursystem-32.exe"
if "%~1"=="classico" set "NOME=exploreyoursystem-classico.exe"
exit /b 0


:pronto
rem Diz onde ficou o executável de %1 bits e o põe na lista do release.
call :nome %~1
set "EXE_%~1=!PRONTOS!\!NOME!"
set ARQUIVOS=!ARQUIVOS! "!PRONTOS!\!NOME!"
set "QUAL=%~1 bits"
if "%~1"=="classico" set "QUAL=Windows 95 ao XP"
for %%F in ("!PRONTOS!\!NOME!") do echo Pronto, !QUAL!: %%~fF ^(%%~zF bytes^)
exit /b 0


:copiado
call :nome %~1
echo Copiado para: !DESTINO!\!NOME!
exit /b 0


:alvo_comum
rem O alvo oficial do Rust para %1 bits (Windows 10 em diante), em ALVO_RUST.
set "ALVO_RUST=x86_64-pc-windows-msvc"
if "%~1"=="32" set "ALVO_RUST=i686-pc-windows-msvc"
if defined RUSTUP rustup target add !ALVO_RUST! >nul 2>nul
exit /b 0


:compilar
rem Compila a versão de %1 bits. O caminho do executável fica em FEITO_%1.
set "MAQUINA=x86_64"
if "%~1"=="32" set "MAQUINA=i686"
if "!CFG_windows7!"=="1" (
    echo.
    echo Compilando a versão !VERSAO! de %~1 bits, para o Windows 7 em diante...
    rem O alvo do Windows 7 não vem pronto: o cargo recompila a biblioteca
    rem padrão, o que o Rust só libera com esta variável.
    set "RUSTC_BOOTSTRAP=1"
    cargo build --release -Zbuild-std=std,panic_abort --target !MAQUINA!-win7-windows-msvc
    set "RESULTADO=!ERRORLEVEL!"
    set "RUSTC_BOOTSTRAP="
    if "!RESULTADO!"=="0" (
        set "FEITO_%~1=!ALVO!\!MAQUINA!-win7-windows-msvc\release\exploreyoursystem.exe"
        exit /b 0
    )
    echo.
    echo Aviso: a compilação para o Windows 7 falhou. Tentando a comum, para o
    echo Windows 10 em diante.
)
call :alvo_comum %~1
echo.
echo Compilando a versão !VERSAO! de %~1 bits, para o Windows 10 em diante...
cargo build --release --target !ALVO_RUST!
if errorlevel 1 exit /b 1
set "FEITO_%~1=!ALVO!\!ALVO_RUST!\release\exploreyoursystem.exe"
exit /b 0


:compilar_classico
rem A versão para o Windows 95 ao XP, na pasta "classico". Só precisa do Rust (nem
rem do Visual Studio): recompila o miolo da biblioteca dele para um 486.
set "FEITO_classico="
if not exist "classico\Cargo.toml" exit /b 0
if not defined RUSTUP (
    echo Aviso: sem o rustup não dá para compilar a versão para o Windows 95 ao XP.
    exit /b 0
)
rustup component add rust-src >nul 2>nul
echo.
echo Compilando a versão para o Windows 95 ao XP...
set "ANTES=!RUSTFLAGS!"
set "RUSTFLAGS="
set "RUSTC_BOOTSTRAP=1"
pushd classico
cargo build --release --target-dir "!ALVO!\classico"
set "RESULTADO=!ERRORLEVEL!"
popd
set "RUSTC_BOOTSTRAP="
set "RUSTFLAGS=!ANTES!"
if not "!RESULTADO!"=="0" (
    echo.
    echo Aviso: a versão para o Windows 95 ao XP não compilou. As outras seguem.
    exit /b 0
)
set "FEITO_classico=!ALVO!\classico\i486-pc-windows95\release\exploreyoursystem-classico.exe"
exit /b 0


:testar_classico
rem Os testes rodam neste Windows, com a biblioteca padrão comum de 32 bits.
echo.
echo Rodando os testes da versão para o Windows 95 ao XP...
rem Daqui, e não de dentro da pasta: a configuração de lá é só do alvo 486.
call :alvo_comum 32
cargo test --manifest-path classico\Cargo.toml --target !ALVO_RUST! --target-dir "!ALVO!\classico"
exit /b !ERRORLEVEL!


:copiar
rem Copia o executável de %1 bits para a pasta %2, mesmo que o de lá esteja aberto.
call :nome %~1
if not exist "%~2\" mkdir "%~2" >nul 2>nul
copy /y "!FEITO_%~1!" "%~2\!NOME!" >nul 2>nul
if not errorlevel 1 exit /b 0
rem A cópia falhou: em uso (o programa está aberto dali) ou sem permissão.
call :afastar "%~2\!NOME!"
if errorlevel 1 (
    echo.
    echo Não deu para copiar para %~2\!NOME!
    echo Sem permissão na pasta? Rode o compilar.bat como administrador.
    exit /b 1
)
copy /y "!FEITO_%~1!" "%~2\!NOME!" >nul 2>nul
if errorlevel 1 (
    move /y "!AFASTADO!" "%~2\!NOME!" >nul 2>nul
    echo.
    echo Não deu para copiar para %~2\!NOME! ^(a versão anterior foi mantida^).
    exit /b 1
)
del /q "!AFASTADO!" >nul 2>nul
if exist "!AFASTADO!" set "AINDA_ABERTO=1"
exit /b 0


:publicar
echo.
echo Publicando no GitHub...
where gh >nul 2>nul
if errorlevel 1 (
    echo O GitHub CLI ^(gh^) não foi encontrado. Instale por https://cli.github.com
    echo e conecte sua conta uma vez com: gh auth login
    exit /b 1
)
gh auth status >nul 2>nul
if errorlevel 1 (
    echo O gh não está conectado à sua conta. Rode uma vez: gh auth login
    exit /b 1
)
set "REPO="
if defined CFG_repo set "REPO=--repo !CFG_repo!"
set "TAG=!CFG_tag!"
if not defined TAG set "TAG=v!VERSAO!"
if /i "!TAG!"=="data" (
    for /f %%D in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmm"') do set "TAG=v!VERSAO!-%%D"
)

rem A tag aponta para o commit compilado, se ele já está no GitHub.
set "ALVO_TAG="
set "COMMIT="
for /f %%H in ('git rev-parse HEAD 2^>nul') do set "COMMIT=%%H"
if defined COMMIT (
    set "NO_GITHUB="
    for /f %%R in ('git branch -r --contains !COMMIT! 2^>nul') do set "NO_GITHUB=1"
    if defined NO_GITHUB (
        set "ALVO_TAG=--target !COMMIT!"
    ) else (
        echo Aviso: o commit compilado ainda não está no GitHub ^(falta git push^);
        echo a tag vai apontar para o ramo padrão do repositório.
    )
    git diff --quiet HEAD -- 2>nul
    if errorlevel 1 echo Aviso: há mudanças locais não commitadas no que foi compilado.
)

gh release view "!TAG!" !REPO! >nul 2>nul
if not errorlevel 1 (
    echo O release !TAG! já existe: substituindo os executáveis dele.
    gh release upload "!TAG!" !ARQUIVOS! !REPO! --clobber
    if errorlevel 1 (
        echo O envio para o release falhou.
        exit /b 1
    )
) else (
    set "EXTRAS="
    if "!CFG_rascunho!"=="1" set "EXTRAS=!EXTRAS! --draft"
    if "!CFG_previa!"=="1" set "EXTRAS=!EXTRAS! --prerelease"
    gh release create "!TAG!" !ARQUIVOS! !REPO! !ALVO_TAG! --title "Explore your System !TAG!" --generate-notes !EXTRAS!
    if errorlevel 1 (
        echo A criação do release falhou.
        exit /b 1
    )
)
for /f "usebackq delims=" %%U in (`gh release view "!TAG!" !REPO! --json url -q .url 2^>nul`) do echo Release: %%U
exit /b 0


:afastar
rem Renomeia %1 para <nome>.old.exe (funciona mesmo com o programa aberto).
rem Devolve o novo nome em AFASTADO; errorlevel 1 se não conseguiu.
set "AFASTADO=%~dpn1.old.exe"
del /q "!AFASTADO!" >nul 2>nul
if exist "!AFASTADO!" set "AFASTADO=%~dpn1.!RANDOM!.old.exe"
move /y "%~1" "!AFASTADO!" >nul 2>nul
if exist "%~1" exit /b 1
exit /b 0


:aparar
rem Tira os espaços do começo e do fim de VALOR.
if not defined VALOR exit /b 0
if "!VALOR:~0,1!"==" " set "VALOR=!VALOR:~1!" & goto aparar
if "!VALOR:~-1!"==" " set "VALOR=!VALOR:~0,-1!" & goto aparar
exit /b 0


:normalizar
rem sim/s/true/yes/1 = 1; qualquer outra coisa = 0.
for %%N in (%*) do (
    set "V=!CFG_%%N!"
    if /i "!V!"=="sim" set "V=1"
    if /i "!V!"=="s" set "V=1"
    if /i "!V!"=="true" set "V=1"
    if /i "!V!"=="yes" set "V=1"
    if not "!V!"=="1" set "V=0"
    set "CFG_%%N=!V!"
)
exit /b 0


:ajuda
echo Uso: compilar.bat [pasta] [atualizar] [teste] [release ^| semrelease] [naoabrir] [64 ^| 32] [semclassico]
echo   pasta        para onde copiar os executáveis prontos. Pode vir só o
echo                caminho ^(C:\Ferramentas\ExploreYourSystem^) ou com nome:
echo                saida C:\pasta, saida=C:\pasta, -o C:\pasta. Vale mais que o
echo                compilar.ini; relativo à pasta de onde o bat foi chamado.
echo   atualizar    baixa o código novo do Git antes de compilar ^(git pull^)
echo   teste        roda também os testes ^(cargo test^)
echo   release      publica os executáveis num release do GitHub ^(precisa do gh^)
echo   semrelease   não publica, mesmo que o compilar.ini mande
echo   naoabrir     não abre a versão nova no fim ^(o padrão é abrir: ela
echo                fecha a que estiver aberta e assume o lugar dela^)
echo   64, 32       compila só essa versão ^(o padrão é compilar as duas:
echo                exploreyoursystem.exe, de 64 bits, e exploreyoursystem-32.exe^)
echo   semclassico  não compila a versão para o Windows 95 ao XP
echo                ^(exploreyoursystem-classico.exe^)
echo As demais opções ^(tag, rascunho, prévia...^) ficam no compilar.ini.
set "CODIGO=0"
goto fim

:falha
set "CODIGO=1"

:fim
rem Aberto com dois cliques: espera uma tecla antes de fechar a janela.
echo %cmdcmdline% | find /i "/c" >nul && pause
exit /b %CODIGO%
