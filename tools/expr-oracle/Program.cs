// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

using System.Collections;
using System.Globalization;
using System.Reflection;
using System.Text.Json;
using System.Text.Json.Serialization;
using NCalc;
using NCalc.Exceptions;
using NINA.Sequencer.Logic;
using NINA.Sequencer.Logic.SymbolFunctions;

CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
CultureInfo.CurrentUICulture = CultureInfo.InvariantCulture;
Console.InputEncoding = new System.Text.UTF8Encoding(false);
Console.OutputEncoding = new System.Text.UTF8Encoding(false);

var json = new JsonSerializerOptions
{
    PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    NumberHandling = JsonNumberHandling.AllowNamedFloatingPointLiterals,
    WriteIndented = true,
};
using var inputs = JsonDocument.Parse(Console.In.ReadToEnd());
var source = inputs.RootElement.ValueKind == JsonValueKind.Array
    ? inputs.RootElement : inputs.RootElement.GetProperty("cases");
var entries = source.Deserialize<Case[]>(json) ?? [];
var observed = entries.Select(entry => new { entry.Id, entry.Expression, entry.Symbols, entry.NCalc, expected = Evaluate(entry) }).ToArray();
Console.WriteLine(JsonSerializer.Serialize(new
{
    oracle = new
    {
        ncalc = typeof(Expression).Assembly.GetName().Version!.ToString(),
        immutable = typeof(System.Collections.Immutable.ImmutableArray).Assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>()!.InformationalVersion,
        timeZone = TimeZoneInfo.Local.Id,
    },
    cases = observed,
}, json));

static object Evaluate(Case entry)
{
    try
    {
        var symbols = (entry.Symbols ?? []).ToDictionary(pair => pair.Key, pair => Input(pair.Value));
        var broker = new Symbols(symbols);
        var expression = entry.NCalc ? new Expression(entry.Expression, ExpressionOptions.IgnoreCaseAtBuiltInFunctions) :
            NCalcExpressionAdapter.Create(entry.Expression);
        if (expression.LogicalExpression == null && expression.HasErrors())
            return new { kind = "parse_error", message = expression.Error?.Message };
        foreach (var (key, value) in symbols)
            expression.Parameters[key] = value;
        if (!entry.NCalc)
        {
            SymbolFunction[] functions = [
                ..new MathFunctions(broker), ..new LogicFunctions(broker),
                ..new TimeFunctions(broker), ..new StringFunctions(broker), ..new UtilityFunctions(broker),
            ];
            expression.EvaluateFunction += (name, args) =>
            {
                var legacy = name.IndexOf(name.Contains('.') ? '.' : '_');
                var candidates = functions.Where(function => function.Key.Equals(name, StringComparison.OrdinalIgnoreCase)).ToArray();
                if (candidates.Length == 0 && legacy > 0)
                    candidates = functions.Where(function => function.Key.Equals(name[(legacy + 1)..], StringComparison.OrdinalIgnoreCase)).ToArray();
                var function = candidates.SingleOrDefault() ?? throw new NCalcEvaluationException($"Function not found: {name}");
                var input = new NCalcSymbolFunctionArguments(args.Parameters);
                function.ValidateArgs(name, input);
                args.Result = function.Implementation(input);
            };
        }
        return Output(expression.Evaluate());
    }
    catch (NCalcParserException error)
    {
        return new { kind = "parse_error", message = error.Message };
    }
    catch (Exception error)
    {
        if (error is FileNotFoundException or FileLoadException or TypeLoadException or MissingMethodException)
            throw;
        return new { kind = "eval_error", message = error.GetBaseException().Message };
    }
}

static object Input(JsonElement value) => value.ValueKind switch
{
    JsonValueKind.Null => null,
    JsonValueKind.False => false,
    JsonValueKind.True => true,
    JsonValueKind.String => value.GetString(),
    JsonValueKind.Number when value.TryGetInt32(out int integer) => integer,
    JsonValueKind.Number when value.TryGetInt64(out long integer) => integer,
    JsonValueKind.Number => value.GetDouble(),
    _ => throw new ArgumentException("unsupported oracle symbol"),
};

static object Output(object value) => value switch
{
    null => new { kind = "null" },
    bool item => new { kind = "bool", value = item },
    sbyte or byte or short or ushort or int =>
        new { kind = "int", value = Convert.ToInt32(value, CultureInfo.InvariantCulture) },
    long item => new { kind = "long", value = item },
    uint or ulong => new { kind = "unsigned", value = Convert.ToUInt64(value, CultureInfo.InvariantCulture) },
    double or float or decimal => new { kind = "float", value = Convert.ToDouble(value, CultureInfo.InvariantCulture) },
    string item => new { kind = "text", value = item },
    char item => new { kind = "text", value = item.ToString() },
    DateTime item => new { kind = "date_time", value = item.ToString("yyyy-MM-ddTHH:mm:ss.fffffff", CultureInfo.InvariantCulture) },
    TimeSpan item => new { kind = "duration", value = item.Ticks },
    IEnumerable items => new { kind = "list", value = items.Cast<object>().Select(Output).ToArray() },
    _ => throw new ArgumentException($"Unsupported oracle output type {value.GetType().FullName}"),
};

internal sealed record Case(string Id, string Expression, Dictionary<string, JsonElement> Symbols = null, bool NCalc = false);

internal sealed class Symbols(Dictionary<string, object> values) : ISymbolBroker
{
    public bool TryGetValue(string key, out object value) => values.TryGetValue(key, out value);
}
