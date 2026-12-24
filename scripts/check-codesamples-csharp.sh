#!/usr/bin/env bash
# Compile each C# code sample (#547) as its own program, as a reader would:
# top-level statements allow one sample per project.
#
#   scripts/check-codesamples-csharp.sh                        the samples
#   scripts/check-codesamples-csharp.sh <sources> <work dir>   other copies of
#       them, keeping the build (check-codesamples-run.py)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ $# -eq 2 ]; then
  sources="$1"
  work="$2"
  mkdir -p "$work"
else
  sources="$root/docs/codesamples/csharp"
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
fi

projects=()
for sample in "$sources"/*.cs; do
  name="$(basename "$sample" .cs)"
  mkdir -p "$work/$name"
  cat > "$work/$name/$name.csproj" <<XML
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net8.0</TargetFramework>
    <Nullable>enable</Nullable>
    <EnableDefaultCompileItems>false</EnableDefaultCompileItems>
  </PropertyGroup>
  <ItemGroup>
    <Compile Include="$sample" />
    <ProjectReference Include="$root/bindings/csharp/MarketdataUniffi/MarketdataUniffi.csproj" />
  </ItemGroup>
</Project>
XML
  projects+=("$name/$name.csproj")
done

# One build for all of them, so the SDK is built once.
{
  echo '<Project>'
  echo '  <ItemGroup>'
  printf '    <Sample Include="%s" />\n' "${projects[@]}"
  echo '  </ItemGroup>'
  echo '  <Target Name="Restore"><MSBuild Projects="@(Sample)" Targets="Restore" BuildInParallel="true" /></Target>'
  echo '  <Target Name="Build"><MSBuild Projects="@(Sample)" Targets="Build" BuildInParallel="true" /></Target>'
  echo '</Project>'
} > "$work/all.proj"

dotnet msbuild "$work/all.proj" -t:Restore -nologo -v:quiet
dotnet msbuild "$work/all.proj" -t:Build -nologo -v:quiet -m
echo "${#projects[@]} C# samples compiled"
