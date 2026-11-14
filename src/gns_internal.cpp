// GNS internals the public API hides.

#include <atomic>
#include <cstdint>
#include <cstring>
#include <string>

#include <steam/steamnetworkingsockets.h>

#include "../vendor/GameNetworkingSockets/src/common/crypto.h"
#include "../vendor/GameNetworkingSockets/src/steamnetworkingsockets/clientlib/csteamnetworkingsockets.h"
#include "../vendor/GameNetworkingSockets/src/steamnetworkingsockets/steamnetworkingsockets_certstore.h"

using namespace SteamNetworkingSocketsLib;

// Strict once Steam's CA is trusted.
static std::atomic<bool> g_require_signed{false};

namespace SteamNetworkingSocketsLib {
// Called by the patched connections file.
EUnsignedCert AureliaRemoteUnsignedCert() {
	return g_require_signed ? k_EUnsignedCert_Disallow : k_EUnsignedCert_Allow;
}
} // namespace SteamNetworkingSocketsLib

static void fail(char *err, int32_t err_len, const char *msg) {
	if (err && err_len > 0) {
		std::strncpy(err, msg, (size_t)err_len - 1);
		err[err_len - 1] = '\0';
	}
}

extern "C" {

// Certs and peers are app-scoped.
__attribute__((visibility("hidden"))) void aurelia_gns_set_app_id(uint32_t app_id) {
	SteamNetworkingGlobalLock lock("aurelia_gns_set_app_id");
	auto *utils = static_cast<CSteamNetworkingUtils *>(SteamNetworkingUtils_LibV4());
	utils->SetAppID(app_id);
}

// Steam cert, no local CA chain.
__attribute__((visibility("hidden"))) bool
aurelia_gns_set_steam_certificate(const void *data, int32_t len, char *err, int32_t err_len) {
	auto *sockets = static_cast<CSteamNetworkingSockets *>(SteamNetworkingSockets_LibV12());
	CMsgSteamDatagramCertificateSigned signed_cert;
	// Wipes the key copy on exit.
	struct KeyWipe {
		CMsgSteamDatagramCertificateSigned &msg;
		~KeyWipe() {
			if (msg.has_private_key_data()) {
				std::string *key = msg.mutable_private_key_data();
				if (!key->empty())
					SecureZeroMemory(&(*key)[0], key->size());
			}
		}
	} key_wipe{signed_cert};
	CMsgSteamDatagramCertificate cert;
	if (!sockets || len <= 0 || !signed_cert.ParseFromArray(data, len) ||
	    !signed_cert.has_private_key_data() || !cert.ParseFromString(signed_cert.cert())) {
		fail(err, err_len, "certificate does not parse");
		return false;
	}

	// Must name us and our app.
	SteamNetworkingErrMsg msg;
	SteamNetworkingIdentity cert_identity, own_identity;
	cert_identity.Clear();
	if (SteamNetworkingIdentityFromCert(cert_identity, cert, msg) <= 0) {
		fail(err, err_len, "certificate names no identity");
		return false;
	}
	if (!sockets->GetIdentity(&own_identity) || !(own_identity == cert_identity)) {
		fail(err, err_len, "certificate is for another identity");
		return false;
	}

	CECSigningPrivateKey key;
	if (!key.SetRawDataFromStdString(signed_cert.private_key_data())) {
		fail(err, err_len, "invalid private key");
		return false;
	}
	char key_pem[1024];
	uint32_t key_len = 0;
	bool have_key = key.GetAsPEM(key_pem, sizeof(key_pem), &key_len);
	key.Wipe();
	if (!have_key) {
		fail(err, err_len, "private key encoding failed");
		return false;
	}

	{
		// Clear keeps the buffer: wipe.
		std::string *raw = signed_cert.mutable_private_key_data();
		if (!raw->empty())
			SecureZeroMemory(&(*raw)[0], raw->size());
	}
	signed_cert.clear_private_key_data();
	std::string body = signed_cert.SerializeAsString();
	std::string b64(CCrypto::Base64EncodeMaxOutput(body.size(), "\n") + 1, '\0');
	uint32_t b64_len = (uint32_t)b64.size();
	if (!CCrypto::Base64Encode(body.data(), body.size(), &b64[0], &b64_len, "\n")) {
		SecureZeroMemory(key_pem, sizeof(key_pem));
		fail(err, err_len, "certificate encoding failed");
		return false;
	}
	b64.resize(b64_len);
	std::string cert_pem = "-----BEGIN STEAMDATAGRAM CERT-----\n" + b64 +
			       "\n-----END STEAMDATAGRAM CERT-----\n";

	bool ok;
	{
		SteamNetworkingGlobalLock lock("aurelia_gns_set_steam_certificate");
		AppId_t app = sockets->m_pSteamNetworkingUtils->GetAppID();
		if (!CheckCertAppID(cert, nullptr, app, msg)) {
			SecureZeroMemory(key_pem, sizeof(key_pem));
			fail(err, err_len, msg);
			return false;
		}
		// Wipes key_pem itself.
		ok = sockets->SetCertificateAndPrivateKey(cert_pem.data(), (int)cert_pem.size(),
							  key_pem, (int)key_len);
	}
	SecureZeroMemory(key_pem, sizeof(key_pem));
	if (!ok) {
		SteamNetAuthenticationStatus_t status;
		sockets->GetAuthenticationStatus(&status);
		fail(err, err_len, status.m_debugMsg);
	}
	return ok;
}

// 0 failed, 1 added, 2 trusted.
__attribute__((visibility("hidden"))) int32_t aurelia_gns_add_ca_cert(const char *base64,
								     char *err,
								     int32_t err_len) {
	if (!base64 || !*base64) {
		fail(err, err_len, "empty certificate");
		return 0;
	}
	SteamNetworkingErrMsg msg;
	CMsgSteamDatagramCertificateSigned signed_cert;
	CMsgSteamDatagramCertificate cert;
	if (!ParseCertFromBase64(base64, std::strlen(base64), signed_cert, msg) ||
	    !cert.ParseFromString(signed_cert.cert())) {
		fail(err, err_len, "certificate does not parse");
		return 0;
	}
	uint64 key_id = CalculatePublicKeyID_Ed25519(cert.key_data().data(), cert.key_data().size());
	SteamNetworkingGlobalLock lock("aurelia_gns_add_ca_cert");
	if (!CertStore_AddCertFromBase64(base64, msg)) {
		fail(err, err_len, msg);
		return 0;
	}
	auto *utils = static_cast<CSteamNetworkingUtils *>(SteamNetworkingUtils_LibV4());
	if (!key_id || !CertStore_CheckPublicKey(key_id, utils->GetTimeSecure(), msg)) {
		fail(err, err_len, msg);
		return 1;
	}
	return 2;
}

__attribute__((visibility("hidden"))) void aurelia_gns_require_signed_peers(bool on) {
	g_require_signed = on;
}

// Test helper: fresh self-signed root.
__attribute__((visibility("hidden"))) int32_t aurelia_gns_test_root_cert(char *out, int32_t cap) {
	CECSigningPublicKey pub;
	CECSigningPrivateKey key;
	CCrypto::GenerateSigningKeyPair(&pub, &key);
	std::string raw;
	if (!pub.GetRawDataAsStdString(&raw))
		return 0;
	auto *utils = static_cast<CSteamNetworkingUtils *>(SteamNetworkingUtils_LibV4());
	time_t now = utils->GetTimeSecure();
	CMsgSteamDatagramCertificate cert;
	cert.set_key_type(CMsgSteamDatagramCertificate_EKeyType_ED25519);
	cert.set_key_data(raw);
	cert.set_time_created((uint32)(now - 60));
	cert.set_time_expiry((uint32)(now + 86400));
	CMsgSteamDatagramCertificateSigned signed_cert;
	cert.SerializeToString(signed_cert.mutable_cert());
	CryptoSignature_t sig;
	key.GenerateSignature(signed_cert.cert().data(), signed_cert.cert().size(), &sig);
	signed_cert.set_ca_key_id(CalculatePublicKeyID_Ed25519(raw.data(), raw.size()));
	signed_cert.set_ca_signature(&sig, sizeof(sig));
	std::string body = signed_cert.SerializeAsString();
	uint32_t len = (uint32_t)cap;
	if (!out || cap <= 0 || !CCrypto::Base64Encode(body.data(), body.size(), out, &len, nullptr))
		return 0;
	return (int32_t)len;
}

__attribute__((visibility("hidden"))) bool aurelia_gns_requires_signed_peers() {
	return g_require_signed;
}

// Test helper: what patched GNS sees.
__attribute__((visibility("hidden"))) int32_t aurelia_gns_remote_unsigned_policy() {
	return (int32_t)AureliaRemoteUnsignedCert();
}

} // extern "C"
