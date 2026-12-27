_PIN = Label("//third_party/libharness:pin.json")
_HEX_DIGITS = "0123456789abcdef"

def _require(pin, field):
    value = pin.get(field)
    if value == None or value == "":
        fail("third_party/libharness/pin.json: missing required field %r" % field)
    if type(value) != "string":
        fail("third_party/libharness/pin.json: field %r must be a string" % field)
    return value

def _is_lower_hex(value):
    if value == "":
        return False
    for ch in value.elems():
        if ch not in _HEX_DIGITS:
            return False
    return True

def _upstream_basename(upstream):
    for separator in ["?", "#"]:
        index = upstream.find(separator)
        if index >= 0:
            upstream = upstream[:index]
    return upstream.split("/")[-1]

def _check_sha(pin, field):
    value = _require(pin, field)
    if len(value) != 64 or not _is_lower_hex(value):
        fail("third_party/libharness/pin.json: %s %r is not 64 lowercase hex digits" % (field, value))
    return value

def _check_relative(value, field):
    if value.startswith("/") or "\\" in value:
        fail("third_party/libharness/pin.json: %s %r must be a relative POSIX path" % (field, value))
    for part in value.split("/"):
        if part == "" or part == "." or part == "..":
            fail("third_party/libharness/pin.json: %s %r has an invalid path component" % (field, value))
    return value

def _parse_pin(ctx):
    pin = json.decode(ctx.read(ctx.attr.pin))
    name = _require(pin, "name")
    if name != "libharness":
        fail("third_party/libharness/pin.json: name %r must be \"libharness\"" % name)
    _require(pin, "version")
    upstream = _require(pin, "upstream")
    if not upstream.startswith("https://"):
        fail("third_party/libharness/pin.json: upstream %r is not https" % upstream)
    _check_sha(pin, "sha256")
    _require(pin, "owner_repo")
    asset = _require(pin, "asset")
    upstream_basename = _upstream_basename(upstream)
    if asset != upstream_basename:
        fail(
            "third_party/libharness/pin.json: asset %r does not match upstream basename %r" % (
                asset,
                upstream_basename,
            ),
        )
    _check_relative(_require(pin, "binary_path"), "binary_path")
    _check_sha(pin, "binary_sha256")
    _check_relative(_require(pin, "header_path"), "header_path")
    _check_sha(pin, "header_sha256")
    strip_prefix = pin.get("strip_prefix", "")
    if type(strip_prefix) != "string":
        fail("third_party/libharness/pin.json: strip_prefix must be a string")
    if strip_prefix != "":
        _check_relative(strip_prefix, "strip_prefix")
    return pin

def _render_build_file(header_path, library_path, include_dir):
    return """load("@rules_cc//cc:cc_import.bzl", "cc_import")
load("@rules_cc//cc:cc_library.bzl", "cc_library")

package(default_visibility = ["//visibility:public"])

cc_import(
    name = "libharness_archive",
    hdrs = ["%s"],
    static_library = "%s",
)

cc_library(
    name = "libharness",
    includes = ["%s"],
    linkstatic = True,
    deps = [":libharness_archive"],
)
""" % (header_path, library_path, include_dir)

def _extract_member(ctx, pin, path_field, sha_field, staging):
    member = pin[path_field]
    staged = staging + "/" + member
    if not ctx.path(staged).exists:
        fail("third_party/libharness: expected archive file %r is missing" % member)
    ctx.download(
        url = "file://" + str(ctx.path(staged)),
        sha256 = pin[sha_field],
        output = member,
    )

def _libharness_archive_impl(ctx):
    pin = _parse_pin(ctx)
    staging = "_archive"
    ctx.download_and_extract(
        url = pin["upstream"],
        sha256 = pin["sha256"],
        stripPrefix = pin.get("strip_prefix", ""),
        output = staging,
    )
    _extract_member(ctx, pin, "header_path", "header_sha256", staging)
    _extract_member(ctx, pin, "binary_path", "binary_sha256", staging)
    ctx.delete(staging)
    include_dir = pin["header_path"].split("/")[0]
    ctx.file("BUILD.bazel", _render_build_file(pin["header_path"], pin["binary_path"], include_dir))

_libharness_archive = repository_rule(
    implementation = _libharness_archive_impl,
    attrs = {
        "pin": attr.label(
            default = _PIN,
            allow_single_file = True,
        ),
    },
)

def _libharness_impl(module_ctx):
    for mod in module_ctx.modules:
        for tag in mod.tags.archive:
            _libharness_archive(
                name = tag.name,
                pin = tag.pin,
            )

libharness = module_extension(
    implementation = _libharness_impl,
    tag_classes = {
        "archive": tag_class(
            attrs = {
                "name": attr.string(mandatory = True),
                "pin": attr.label(default = _PIN, allow_single_file = True),
            },
        ),
    },
)
