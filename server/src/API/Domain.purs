-- | Domain lens: per-project concept analytics + critical-path traces,
-- | driven by <repo>/minard-domain.json. All logic lives in the FFI
-- | (API/Domain.js); this module adapts it to HTTPurple.
module API.Domain (getDomainSummary) where

import Prelude

import Control.Promise (Promise, toAffE)
import Database.DuckDB (Database)
import Effect (Effect)
import Effect.Aff (Aff)
import HTTPurple (Response, ok')
import HTTPurple.Headers (ResponseHeaders, headers)

foreign import getDomainSummaryJson_ :: Database -> Effect (Promise String)

jsonHeaders :: ResponseHeaders
jsonHeaders = headers
  { "Content-Type": "application/json"
  , "Access-Control-Allow-Origin": "*"
  }

-- | GET /api/v2/domain/summary
getDomainSummary :: Database -> Aff Response
getDomainSummary db = do
  json <- toAffE (getDomainSummaryJson_ db)
  ok' jsonHeaders json
