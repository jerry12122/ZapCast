package com.zapcast.protocol

/**
 * Minimal JSON writer/parser that matches `serde_json` compact output used on the wire.
 * Strings keep UTF-8 as-is; only `"`, `\`, and control characters are escaped.
 */
sealed class JsonValue {
    data class Obj(val fields: LinkedHashMap<String, JsonValue>) : JsonValue() {
        fun str(key: String): String? = (fields[key] as? Str)?.value
        fun bool(key: String): Boolean? = (fields[key] as? Bool)?.value
        fun num(key: String): Number? = (fields[key] as? Num)?.value
        fun arr(key: String): List<JsonValue>? = (fields[key] as? Arr)?.items
        fun isNull(key: String): Boolean = fields[key] is Null || !fields.containsKey(key)
        fun optStr(key: String): String? {
            val v = fields[key] ?: return null
            return if (v is Null) null else (v as? Str)?.value
        }
        fun optNum(key: String): Number? {
            val v = fields[key] ?: return null
            return if (v is Null) null else (v as? Num)?.value
        }
    }
    data class Arr(val items: List<JsonValue>) : JsonValue()
    data class Str(val value: String) : JsonValue()
    data class Num(val value: Number, val raw: String) : JsonValue()
    data class Bool(val value: Boolean) : JsonValue()
    data object Null : JsonValue()
}

object Json {
    fun stringify(value: JsonValue): String {
        val sb = StringBuilder()
        write(sb, value)
        return sb.toString()
    }

    fun parse(text: String): JsonValue {
        val p = Parser(text.trim())
        val v = p.parseValue()
        p.skipWs()
        if (!p.eof()) throw JsonException("trailing data")
        return v
    }

    fun obj(vararg pairs: Pair<String, JsonValue?>): JsonValue.Obj {
        val map = LinkedHashMap<String, JsonValue>()
        for ((k, v) in pairs) {
            if (v != null) map[k] = v
        }
        return JsonValue.Obj(map)
    }

    fun str(s: String) = JsonValue.Str(s)
    fun num(n: Number) = JsonValue.Num(n, formatNumber(n))
    fun bool(b: Boolean) = JsonValue.Bool(b)
    fun arr(items: List<JsonValue>) = JsonValue.Arr(items)
    fun arrStr(items: List<String>) = JsonValue.Arr(items.map { JsonValue.Str(it) })
    val NULL: JsonValue = JsonValue.Null

    fun formatNumber(n: Number): String = when (n) {
        is Float -> formatFloat(n.toDouble())
        is Double -> formatFloat(n)
        else -> n.toLong().toString()
    }

    /** Match serde_json: integers stay integers; 60.0 stays `60.0`; 1.5 stays `1.5`. */
    private fun formatFloat(d: Double): String {
        if (d.isNaN() || d.isInfinite()) return "null"
        val asLong = d.toLong()
        if (d == asLong.toDouble() && d in Long.MIN_VALUE.toDouble()..Long.MAX_VALUE.toDouble()) {
            return "$asLong.0"
        }
        val s = d.toString()
        return if (s.contains('E') || s.contains('e')) {
            java.math.BigDecimal.valueOf(d).stripTrailingZeros().toPlainString().let {
                if (!it.contains('.')) "$it.0" else it
            }
        } else s
    }

    private fun write(sb: StringBuilder, value: JsonValue) {
        when (value) {
            is JsonValue.Obj -> {
                sb.append('{')
                var first = true
                for ((k, v) in value.fields) {
                    if (!first) sb.append(',')
                    first = false
                    writeString(sb, k)
                    sb.append(':')
                    write(sb, v)
                }
                sb.append('}')
            }
            is JsonValue.Arr -> {
                sb.append('[')
                value.items.forEachIndexed { i, v ->
                    if (i > 0) sb.append(',')
                    write(sb, v)
                }
                sb.append(']')
            }
            is JsonValue.Str -> writeString(sb, value.value)
            is JsonValue.Num -> sb.append(value.raw)
            is JsonValue.Bool -> sb.append(if (value.value) "true" else "false")
            JsonValue.Null -> sb.append("null")
        }
    }

    private fun writeString(sb: StringBuilder, s: String) {
        sb.append('"')
        for (ch in s) {
            when (ch) {
                '"' -> sb.append("\\\"")
                '\\' -> sb.append("\\\\")
                '\b' -> sb.append("\\b")
                '\u000c' -> sb.append("\\f")
                '\n' -> sb.append("\\n")
                '\r' -> sb.append("\\r")
                '\t' -> sb.append("\\t")
                else -> if (ch.code < 0x20) {
                    sb.append("\\u%04x".format(ch.code))
                } else {
                    sb.append(ch)
                }
            }
        }
        sb.append('"')
    }

    class JsonException(message: String) : RuntimeException(message)

    private class Parser(val s: String) {
        var i = 0
        fun eof() = i >= s.length
        fun skipWs() {
            while (i < s.length && s[i].isWhitespace()) i++
        }
        fun peek(): Char {
            skipWs()
            if (eof()) throw JsonException("unexpected end")
            return s[i]
        }
        fun parseValue(): JsonValue {
            return when (val c = peek()) {
                '{' -> parseObj()
                '[' -> parseArr()
                '"' -> JsonValue.Str(parseString())
                't' -> { expect("true"); JsonValue.Bool(true) }
                'f' -> { expect("false"); JsonValue.Bool(false) }
                'n' -> { expect("null"); JsonValue.Null }
                '-', in '0'..'9' -> parseNum()
                else -> throw JsonException("unexpected '$c'")
            }
        }
        fun parseObj(): JsonValue.Obj {
            i++ // {
            val map = LinkedHashMap<String, JsonValue>()
            skipWs()
            if (peek() == '}') { i++; return JsonValue.Obj(map) }
            while (true) {
                skipWs()
                val key = parseString()
                skipWs()
                if (peek() != ':') throw JsonException("expected ':'")
                i++
                map[key] = parseValue()
                skipWs()
                when (peek()) {
                    ',' -> i++
                    '}' -> { i++; return JsonValue.Obj(map) }
                    else -> throw JsonException("expected ',' or '}'")
                }
            }
        }
        fun parseArr(): JsonValue.Arr {
            i++
            val items = ArrayList<JsonValue>()
            skipWs()
            if (peek() == ']') { i++; return JsonValue.Arr(items) }
            while (true) {
                items += parseValue()
                skipWs()
                when (peek()) {
                    ',' -> i++
                    ']' -> { i++; return JsonValue.Arr(items) }
                    else -> throw JsonException("expected ',' or ']'")
                }
            }
        }
        fun parseString(): String {
            skipWs()
            if (s[i] != '"') throw JsonException("expected string")
            i++
            val sb = StringBuilder()
            while (i < s.length) {
                val c = s[i++]
                when (c) {
                    '"' -> return sb.toString()
                    '\\' -> {
                        if (i >= s.length) throw JsonException("bad escape")
                        when (val e = s[i++]) {
                            '"', '\\', '/' -> sb.append(e)
                            'b' -> sb.append('\b')
                            'f' -> sb.append('\u000c')
                            'n' -> sb.append('\n')
                            'r' -> sb.append('\r')
                            't' -> sb.append('\t')
                            'u' -> {
                                if (i + 4 > s.length) throw JsonException("bad unicode")
                                sb.append(s.substring(i, i + 4).toInt(16).toChar())
                                i += 4
                            }
                            else -> throw JsonException("bad escape")
                        }
                    }
                    else -> sb.append(c)
                }
            }
            throw JsonException("unterminated string")
        }
        fun parseNum(): JsonValue.Num {
            skipWs()
            val start = i
            if (s[i] == '-') i++
            while (i < s.length && s[i] in '0'..'9') i++
            var isFloat = false
            if (i < s.length && s[i] == '.') {
                isFloat = true
                i++
                while (i < s.length && s[i] in '0'..'9') i++
            }
            if (i < s.length && (s[i] == 'e' || s[i] == 'E')) {
                isFloat = true
                i++
                if (i < s.length && (s[i] == '+' || s[i] == '-')) i++
                while (i < s.length && s[i] in '0'..'9') i++
            }
            val raw = s.substring(start, i)
            val num: Number = if (isFloat) raw.toDouble() else raw.toLong()
            return JsonValue.Num(num, raw)
        }
        fun expect(lit: String) {
            skipWs()
            if (!s.startsWith(lit, i)) throw JsonException("expected $lit")
            i += lit.length
        }
    }
}
