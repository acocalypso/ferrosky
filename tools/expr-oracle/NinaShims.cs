// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Core/Utility/CoreUtil.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Astrometry/AstroUtil.cs

namespace NINA.Core.Locale
{
    internal sealed class Loc
    {
        internal static Loc Instance { get; } = new();
        internal string this[string label] => label;
    }
}

namespace NINA.Core.Utility
{
    internal static class CoreUtil
    {
        internal static long UnixTimeStampNow() => (long)(DateTime.UtcNow - DateTime.UnixEpoch).TotalSeconds;
        internal static DateTime UnixTimeStampToDateTime(double timestamp) => DateTime.UnixEpoch.AddSeconds(timestamp);
        internal static double ToUnixSeconds(DateTime dateTime) =>
            new DateTimeOffset(dateTime.ToUniversalTime()).ToUnixTimeSeconds();
    }
}

namespace NINA.Astrometry
{
    internal static class AstroUtil
    {
        internal static double ToRadians(double degrees) => (Math.PI / 180d) * degrees;
        internal static double ToDegree(double radians) => radians * (180d / Math.PI);
    }
}

namespace NINA.Sequencer.Logic
{
    public interface ISymbolBroker
    {
        bool TryGetValue(string key, out object value);
    }
}
