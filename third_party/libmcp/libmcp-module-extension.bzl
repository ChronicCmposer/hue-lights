_PIN = Label("//third_party/libmcp:pin.json")
_HEX_DIGITS = "0123456789abcdef"

def _require_string(container, field, label):
    value = container.get(field)
    if value == None or value == "":
        fail("%s: missing required field %r" % (label, field))
    if type(value) != "string":
        fail("%s: field %r must be a string" % (label, field))
    return value

def _optional_string(container, field, label):
    value = container.get(field)
    if value == None:
        fail("%s: missing required field %r" % (label, field))
    if type(value) != "string":
        fail("%s: field %r must be a string" % (label, field))
    return value

def _is_lower_hex(value):
    if value == "":
        return False
    for ch in value.elems():
        if ch not in _HEX_DIGITS:
            return False
    return True

def _check_sha256(value, field, label):
    if len(value) != 64 or not _is_lower_hex(value):
        fail("%s: %s %r is not 64 lowercase hex digits" % (label, field, value))
    return value

def _upstream_basename(upstream):
    for separator in ["?", "#"]:
        index = upstream.find(separator)
        if index >= 0:
            upstream = upstream[:index]
    return upstream.split("/")[-1]

def _check_https_url(url, field, label):
    if not url.startswith("https://"):
        fail("%s: %s %r is not https" % (label, field, url))
    rest = url[len("https://"):]
    host = rest.split("/")[0]
    if host == "":
        fail("%s: %s %r has no host" % (label, field, url))
    if rest.find(" ") >= 0 or rest.find("\t") >= 0 or rest.find("\n") >= 0:
        fail("%s: %s %r must not contain whitespace" % (label, field, url))
    return url

def _check_relative(value, field, label):
    if value == "":
        fail("%s: %s must be a non-empty relative POSIX path" % (label, field))
    if value.startswith("/") or "\\" in value:
        fail("%s: %s %r must be a relative POSIX path" % (label, field, value))
    for part in value.split("/"):
        if part == "" or part == "." or part == "..":
            fail("%s: %s %r has an invalid path component" % (label, field, value))
    return value

def _optional_relative(value, field, label):
    if value == "":
        return value
    return _check_relative(value, field, label)

def _parse_members(entry, label, required_keys):
    members = entry.get("members")
    if members == None or type(members) != "dict":
        fail("%s: missing required field 'members'" % label)
    if len(members) != len(required_keys):
        fail("%s: members must contain exactly %s" % (label, ", ".join(required_keys)))
    for key in members:
        if key not in required_keys:
            fail("%s: unexpected member %r" % (label, key))
    seen_paths = {}
    for key in required_keys:
        member = members.get(key)
        if member == None or type(member) != "dict":
            fail("%s: members is missing %r" % (label, key))
        member_label = "%s.members.%s" % (label, key)
        path = _require_string(member, "path", member_label)
        _check_relative(path, "path", member_label)
        _check_sha256(_require_string(member, "sha256", member_label), "sha256", member_label)
        if seen_paths.get(path) != None:
            fail("%s: member path %r is duplicated" % (label, path))
        seen_paths[path] = key
    return members

def _parse_entry(pin, name, member_keys):
    entry = pin.get(name)
    label = "third_party/libmcp/pin.json: %s" % name
    if entry == None or type(entry) != "dict":
        fail("third_party/libmcp/pin.json: missing required field %r" % name)
    upstream = _require_string(entry, "upstream", label)
    _check_https_url(upstream, "upstream", label)
    _check_sha256(_require_string(entry, "sha256", label), "sha256", label)
    owner_repo = _require_string(entry, "owner_repo", label)
    owner_parts = owner_repo.split("/")
    if len(owner_parts) != 2 or owner_parts[0] == "" or owner_parts[1] == "":
        fail("%s: owner_repo %r must be owner/repo" % (label, owner_repo))
    asset = _require_string(entry, "asset", label)
    upstream_basename = _upstream_basename(upstream)
    if asset != upstream_basename:
        fail("%s: asset %r does not match upstream basename %r" % (label, asset, upstream_basename))
    strip_prefix = _optional_string(entry, "strip_prefix", label)
    _optional_relative(strip_prefix, "strip_prefix", label)
    _parse_members(entry, label, member_keys)
    return entry

def _parse_pin(ctx):
    pin = json.decode(ctx.read(ctx.attr.pin))
    if type(pin) != "dict":
        fail("third_party/libmcp/pin.json: top-level JSON value must be an object")
    name = _require_string(pin, "name", "third_party/libmcp/pin.json")
    if name != "libmcp":
        fail("third_party/libmcp/pin.json: name %r must be \"libmcp\"" % name)
    _require_string(pin, "version", "third_party/libmcp/pin.json")
    _parse_entry(pin, "library", ["binary", "header"])
    _parse_entry(pin, "opencode", ["file"])
    return pin

def _render_build_file(header_path, binary_path, include_dir, opencode_path):
    return """load("@rules_cc//cc:cc_import.bzl", "cc_import")
load("@rules_cc//cc:cc_library.bzl", "cc_library")

package(default_visibility = ["//visibility:public"])

cc_import(
    name = "libmcp_archive",
    hdrs = ["%s"],
    static_library = "%s",
)

cc_library(
    name = "libmcp",
    includes = ["%s"],
    linkstatic = True,
    deps = [":libmcp_archive"],
)

filegroup(
    name = "libmcp_opencode",
    srcs = ["%s"],
)
""" % (header_path, binary_path, include_dir, opencode_path)

def _extract_member(ctx, asset, member, staging):
    member_path = member["path"]
    staged = staging + "/" + member_path
    if not ctx.path(staged).exists:
        fail("third_party/libmcp: archive %r is missing member %r" % (asset, member_path))
    ctx.download(
        url = "file://" + str(ctx.path(staged)),
        sha256 = member["sha256"],
        output = member_path,
    )

def _libmcp_archive_impl(ctx):
    pin = _parse_pin(ctx)
    for entry in [pin["library"], pin["opencode"]]:
        staging = "_" + entry["asset"]
        ctx.download_and_extract(
            url = entry["upstream"],
            sha256 = entry["sha256"],
            stripPrefix = entry["strip_prefix"],
            output = staging,
        )
        for key in entry["members"]:
            _extract_member(ctx, entry["asset"], entry["members"][key], staging)
        ctx.delete(staging)
    library_members = pin["library"]["members"]
    header_path = library_members["header"]["path"]
    binary_path = library_members["binary"]["path"]
    include_dir = "/".join(header_path.split("/")[:-1])
    opencode_path = pin["opencode"]["members"]["file"]["path"]
    ctx.file("BUILD.bazel", _render_build_file(header_path, binary_path, include_dir, opencode_path))

_libmcp_archive = repository_rule(
    implementation = _libmcp_archive_impl,
    attrs = {
        "pin": attr.label(
            default = _PIN,
            allow_single_file = True,
        ),
    },
)

def _libmcp_impl(module_ctx):
    for mod in module_ctx.modules:
        for tag in mod.tags.archive:
            _libmcp_archive(
                name = tag.name,
                pin = tag.pin,
            )

libmcp = module_extension(
    implementation = _libmcp_impl,
    tag_classes = {
        "archive": tag_class(
            attrs = {
                "name": attr.string(mandatory = True),
                "pin": attr.label(default = _PIN, allow_single_file = True),
            },
        ),
    },
)
