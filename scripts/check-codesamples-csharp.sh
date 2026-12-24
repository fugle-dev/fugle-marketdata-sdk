#!/usr/bin/env bash
# Compile each C# code sample (#547) as its own program, as a reader would:
# top-level statements allow one sample per project.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

projects=()
for sample in "$root"/docs/codesamples/csharp/*.cs; do
  name="$(basename "$sample" .cs)"
  mkdir "$work/$name"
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
