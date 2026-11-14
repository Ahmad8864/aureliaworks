// GNS internals the public API hides.

#include <cstdint>
#include <cstring>
#include <string>

#include <steam/steamnetworkingsockets.h>

#include "../vendor/GameNetworkingSockets/src/common/crypto.h"
#include "../vendor/GameNetworkingSockets/src/steamnetworkingsockets/clientlib/csteamnetworkingsockets.h"
#include "../vendor/GameNetworkingSockets/src/steamnetworkingsockets/steamnetworkingsockets_certstore.h"

using namespace SteamNetworkingSocketsLib;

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

} // extern "C"
