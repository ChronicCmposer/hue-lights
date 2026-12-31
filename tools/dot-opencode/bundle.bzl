def _relative_path(from_file, to_path):
    from_dir = from_file.split("/")[:-1]
    to_parts = to_path.split("/")
    common = 0
    limit = min(len(from_dir), len(to_parts))
    for index in range(limit):
        if from_dir[index] != to_parts[index]:
            break
        common += 1
    parts = []
    for _ in range(len(from_dir) - common):
        parts.append("..")
    for index in range(common, len(to_parts)):
        parts.append(to_parts[index])
    return "/".join(parts)

def _opencode_bundle_impl(ctx):
    output = ctx.actions.declare_file(ctx.attr.out)
    args = ctx.actions.args()
    args.add("build")
    args.add(ctx.file.entry.path)
    args.add("--target=node")
    args.add("--format=esm")
    args.add("--outfile=" + output.path)
    inputs = [ctx.file.entry] + ctx.files.srcs
    aliases = []
    for target, module_name in ctx.attr.aliases.items():
        aliases.append((module_name, target))
    aliases = sorted(aliases)
    if aliases:
        tsconfig = ctx.actions.declare_file(ctx.attr.out + ".tsconfig.json")
        paths = {}
        for module_name, target in aliases:
            files = target.files.to_list()
            if len(files) != 1:
                fail("opencode_bundle alias %r must resolve to exactly one file" % module_name)
            alias_file = files[0]
            paths[module_name] = [_relative_path(tsconfig.path, alias_file.path)]
            inputs.append(alias_file)
        ctx.actions.write(
            tsconfig,
            json.encode({"compilerOptions": {"baseUrl": ".", "paths": paths}}),
        )
        args.add("--tsconfig-override=" + tsconfig.path)
        inputs.append(tsconfig)
    for external in ctx.attr.externals:
        args.add("--external=" + external)
    ctx.actions.run(
        executable = ctx.executable.bun,
        arguments = [args],
        inputs = depset(inputs),
        outputs = [output],
        mnemonic = "OpenCodePluginBundle",
        progress_message = "Bundling OpenCode plugin %s" % ctx.label,
        tools = [ctx.executable.bun],
    )
    return [DefaultInfo(files = depset([output]))]

opencode_bundle = rule(
    implementation = _opencode_bundle_impl,
    attrs = {
        "entry": attr.label(allow_single_file = True, mandatory = True),
        "bun": attr.label(
            allow_single_file = True,
            cfg = "exec",
            executable = True,
            mandatory = True,
        ),
        "externals": attr.string_list(default = []),
        "aliases": attr.label_keyed_string_dict(
            allow_files = True,
            default = {},
        ),
        "out": attr.string(mandatory = True),
        "srcs": attr.label_list(allow_files = True),
    },
)
